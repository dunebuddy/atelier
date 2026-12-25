import { Estrela } from "./Estrela";
import { novoSegredo, SegredosDoDocumento } from "./Cofre";
import { copiarLink, linkDoc } from "../links";
import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { AlertTriangle, Link2, Bot, Check, ChevronDown, ChevronRight, Copy, FileDown, KeyRound, LayoutDashboard, PanelRight, FolderOpen, FolderPlus, History, Layers, Pencil, RotateCcw, Send, Trash2, X } from "lucide-react";
import "../redeEstilos.css";
import { abrirBancada } from "./Bancadas";
import { api, Esquema, Item, Nota, Propriedade, propsDoTipo, Valor } from "../api";
import { avisar, falhou, guardar, ler, lerBase64, Rota } from "../ui";
import { useAoReaparecer, useVisivel } from "../visivel";
import { ouvirDados } from "../dados";
import { dataHora } from "../visao";
import { cronometro } from "../telemetria";
import { Historico } from "./Historico";
import { abrirCodigo, ComMencoes } from "./Mencoes";
import { abrirTerminalEmbutido, MenuPasta } from "./MenuPasta";
import { ListaCurta, Relacoes } from "./Relacoes";
import { Arquivos, trazerArquivos, trazerArquivosInteiros } from "./Arquivos";
import { pontoDoArraste } from "../soltar";
import { abrirExplorador } from "./Explorador";
import { Popover, usePopover } from "./Popover";
import { AdicionarProp, BotaoAdicionarProp, MenuProp } from "./Propriedades";
import { IconeEspecie, valorDe, ValorProp } from "./Valor";

// pesados e nem sempre na tela: só carregam quando aparecem pela primeira vez
const EditorMarkdown = lazy(() => import("./EditorMarkdown").then((m) => ({ default: m.EditorMarkdown })));
import type { EditorMd } from "./EditorMarkdown";
import type { DocComPasta } from "../markdown/links";
import { menuDe } from "../menuContexto";
const Exportar = lazy(() => import("./Exportar").then((m) => ({ default: m.Exportar })));

export function PaginaItem({
  esquema, id, ir, aoMudarEsquema, aoCarregar,
}: {
  esquema: Esquema;
  id: number;
  ir: (r: Rota) => void;
  aoMudarEsquema: () => Promise<void>;
  aoCarregar: (it: Item | null) => void;
}) {
  const [item, setItem] = useState<Item | null>(null);
  const [nota, setNota] = useState("");
  const [arrastando, setArrastando] = useState(false);
  const [recargaArquivos, setRecargaArquivos] = useState(0);
  const [historico, setHistorico] = useState<{ alvo: "item" | "nota"; id: number; atual: string } | null>(null);
  const [exportando, setExportando] = useState(false);
  const [menuProp, setMenuProp] = useState<{ ancora: HTMLElement; prop: Propriedade } | null>(null);
  const addProp = usePopover();
  const escolherTipo = usePopover();
  const tituloRef = useRef<HTMLTextAreaElement>(null);

  // quem avisa muda a cada desenho do painel: guardado num ref para não recarregar o item em laço
  const avisarCarga = useRef(aoCarregar);
  avisarCarga.current = aoCarregar;
  const visivel = useVisivel();
  const visivelRef = useRef(visivel);
  visivelRef.current = visivel;

  // estado do corpo no CodeMirror 6: debounce 500 ms, 0 bytes alterados se não editou, e merge 3-vias com sync/MCP
  const editorMd = useRef<EditorMd | null>(null);
  const baseCorpoRef = useRef<string | null>(null);
  const corpoPendenteRef = useRef<string | null>(null);
  const timerCorpoRef = useRef<number | undefined>(undefined);
  const salvandoEmVooRef = useRef(0);
  const geracaoSalvarRef = useRef(0);
  const precisaRecarregarAposSalvarRef = useRef(false);
  const carregarRef = useRef<() => Promise<void>>(() => Promise.resolve());
  const [conflitosCorpo, setConflitosCorpo] = useState(0);
  const conflitosCorpoRef = useRef(0);

  const salvarCorpoAgora = useCallback(async (alvoId: number, texto: string) => {
    if (conflitosCorpoRef.current > 0) return;
    if (baseCorpoRef.current !== null && texto === baseCorpoRef.current) {
      if (corpoPendenteRef.current === texto) corpoPendenteRef.current = null;
      return;
    }
    salvandoEmVooRef.current += 1;
    geracaoSalvarRef.current += 1;
    try {
      const novo = await api.atualizarItem(alvoId, { corpo: texto });
      if (alvoId === id) {
        baseCorpoRef.current = novo.corpo ?? texto;
        if (corpoPendenteRef.current === texto) corpoPendenteRef.current = null;
        setItem((atual) => (atual && atual.id === alvoId ? { ...novo, corpo: atual.corpo } : atual));
        avisarCarga.current(novo);
      }
    } catch (e) {
      falhou(e);
    } finally {
      salvandoEmVooRef.current = Math.max(0, salvandoEmVooRef.current - 1);
      if (salvandoEmVooRef.current === 0 && precisaRecarregarAposSalvarRef.current && alvoId === id) {
        precisaRecarregarAposSalvarRef.current = false;
        void carregarRef.current();
      }
    }
  }, [id]);

  const agendarSalvarCorpo = useCallback((texto: string) => {
    corpoPendenteRef.current = texto;
    if (conflitosCorpoRef.current > 0) return;
    window.clearTimeout(timerCorpoRef.current);
    timerCorpoRef.current = window.setTimeout(() => {
      timerCorpoRef.current = undefined;
      void salvarCorpoAgora(id, texto);
    }, 500);
  }, [id, salvarCorpoAgora]);

  const flushCorpo = useCallback(() => {
    if (timerCorpoRef.current !== undefined) {
      window.clearTimeout(timerCorpoRef.current);
      timerCorpoRef.current = undefined;
    }
    const pendente = corpoPendenteRef.current;
    if (pendente !== null && conflitosCorpoRef.current === 0) {
      void salvarCorpoAgora(id, pendente);
    }
  }, [id, salvarCorpoAgora]);

  // telemetria: da abertura do documento até ele na tela (as releituras não contam)
  const medindo = useRef<ReturnType<typeof cronometro> | null>(null);
  const carregar = useCallback(() => {
    const geracaoInicio = geracaoSalvarRef.current;
    const haviaSalvamento = salvandoEmVooRef.current > 0;
    return api.item(id).then((it) => {
      if (haviaSalvamento || salvandoEmVooRef.current > 0 || geracaoSalvarRef.current !== geracaoInicio) {
        precisaRecarregarAposSalvarRef.current = true;
        if (salvandoEmVooRef.current === 0) {
          precisaRecarregarAposSalvarRef.current = false;
          return carregarRef.current();
        }
        return;
      }
      const servidor = it.corpo ?? "";
      if (baseCorpoRef.current === null) {
        baseCorpoRef.current = servidor;
      } else if (servidor !== baseCorpoRef.current) {
        const baseAnterior = baseCorpoRef.current;
        baseCorpoRef.current = servidor;
        const ed = editorMd.current;
        if (ed) {
          const n = ed.receber(baseAnterior, servidor);
          conflitosCorpoRef.current = n;
          setConflitosCorpo(n);
          if (n > 0) {
            window.clearTimeout(timerCorpoRef.current);
            timerCorpoRef.current = undefined;
          } else {
            const atual = ed.texto();
            if (atual !== servidor) agendarSalvarCorpo(atual);
            else corpoPendenteRef.current = null;
          }
        }
      }
      setItem(it);
      avisarCarga.current(it);
      medindo.current?.();
      medindo.current = null;
    }).catch(falhou);
  }, [id, agendarSalvarCorpo]);
  carregarRef.current = carregar;

  useEffect(() => {
    medindo.current = cronometro("abrir.documento", visivelRef.current);
    baseCorpoRef.current = null;
    corpoPendenteRef.current = null;
    salvandoEmVooRef.current = 0;
    geracaoSalvarRef.current += 1;
    precisaRecarregarAposSalvarRef.current = false;
    conflitosCorpoRef.current = 0;
    setConflitosCorpo(0);
    setItem(null);
    void carregar();
    return () => {
      if (timerCorpoRef.current !== undefined) {
        window.clearTimeout(timerCorpoRef.current);
        timerCorpoRef.current = undefined;
      }
      const pendente = corpoPendenteRef.current;
      if (
        pendente !== null
        && baseCorpoRef.current !== null
        && pendente !== baseCorpoRef.current
        && conflitosCorpoRef.current === 0
      ) {
        void api.atualizarItem(id, { corpo: pendente }).catch(falhou);
      }
      corpoPendenteRef.current = null;
    };
  }, [id, carregar]);

  // relê ao voltar para o app, quando o banco muda (`atelier:dados`) e ao reaparecer (aba, bancada); escondida, fica quieta
  useEffect(() => {
    if (!visivel) return;
    const o = ouvirDados(carregar, 1000);
    return o.parar;
  }, [visivel, carregar]);
  // num vai-e-volta rápido o texto digitado pode ainda não ter sido gravado (o editor espera meio segundo): não relê
  useAoReaparecer(visivel, (ms) => { if (ms > 1000) carregar(); });

  // arrastar arquivos do sistema para cima da página: copia para insumos/ (só no app; o navegador não dá o caminho)
  const itemRef = useRef<Item | null>(null);
  itemRef.current = item;
  const raizRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let solta: (() => void) | undefined;
    let vivo = true;
    import("@tauri-apps/api/webview")
      .then(async ({ getCurrentWebview }) => {
        const f = await getCurrentWebview().onDragDropEvent(async (ev) => {
          // o evento chega em todas as páginas montadas: só a que está à vista recebe o arquivo
          if (!visivelRef.current) { setArrastando(false); return; }
          const p = ev.payload;
          // em cima de uma conversa o arquivo é dela: a página não se oferece nem copia
          const ponto = p.type === "leave" ? undefined : pontoDoArraste(p.position);
          const naConversa = !!ponto && !!document.elementFromPoint(ponto.x, ponto.y)?.closest(".cv-chat");
          if (p.type === "enter" || p.type === "over") setArrastando(!naConversa);
          else if (p.type === "leave") setArrastando(false);
          else if (p.type === "drop") {
            setArrastando(false);
            const it = itemRef.current;
            if (!it || naConversa) return;
            // com as duas metades à vista, só a página onde soltou recebe
            const el = ponto ? document.elementFromPoint(ponto.x, ponto.y) : null;
            if (el && el.closest(".pagina") && raizRef.current && !raizRef.current.contains(el)) return;
            try {
              const rels = await trazerArquivos(it, p.paths);
              // soltou em cima do texto: entra no ponto onde soltou (imagem como imagem, o resto como link)
              if (el?.closest(".cm-editor") && raizRef.current?.contains(el)) editorMd.current?.inserirArquivos(rels, ponto);
              carregar();
              setRecargaArquivos((n) => n + 1);
            } catch (e) {
              falhou(e);
            }
          }
        });
        if (vivo) solta = f;
        else f();
      })
      .catch(() => {});
    return () => { vivo = false; solta?.(); };
  }, [carregar]);

  // título novo e vazio já chega com o cursor nele
  useEffect(() => {
    if (item && !item.titulo) tituloRef.current?.focus();
  }, [item?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  // altura do título acompanha o texto; refaz quando a fonte serifada terminar de carregar e quando a largura do
  // título muda (janela do painel alargada ou estreitada, não só a janela do sistema)
  useEffect(() => {
    const t = tituloRef.current;
    if (!t) return;
    let largura = -1;
    const ajustar = () => { t.style.height = "auto"; t.style.height = t.scrollHeight + "px"; };
    ajustar();
    document.fonts?.ready.then(ajustar);
    const obs = new ResizeObserver(([e]) => {
      const l = Math.round(e.contentRect.width);
      if (l !== largura) { largura = l; ajustar(); }
    });
    obs.observe(t);
    return () => obs.disconnect();
  }, [item?.titulo]);

  // arrastar o nome de uma propriedade na ficha (ganchos antes do retorno antecipado: o React exige a mesma ordem)
  const [arrastandoProp, setArrastandoProp] = useState<number | null>(null);
  // a ficha recolhida vale para todos os documentos (fica só a linha "Ficha")
  const [fichaRecolhida, setFichaRecolhida] = useState<boolean>(() => ler("fichaRecolhida", false));
  useEffect(() => guardar("fichaRecolhida", fichaRecolhida), [fichaRecolhida]);
  const [sobreProp, setSobreProp] = useState<number | null>(null);
  const acabouDeArrastar = useRef(false);
  if (!item) return null;

  const tipo = esquema.tipos.find((t) => t.id === item.tipo_id);
  const props = propsDoTipo(esquema, tipo);
  const noTipo = new Set(props.map((p) => p.id));
  const guardadas = esquema.propriedades.filter((p) => !noTipo.has(p.id) && item.props[p.id] != null);

  const salvar = async (d: Parameters<typeof api.atualizarItem>[1]) => {
    try {
      const novo = await api.atualizarItem(item.id, d);
      if (d.corpo !== undefined) baseCorpoRef.current = novo.corpo ?? d.corpo;
      setItem((atual) => (atual ? { ...novo, corpo: d.corpo !== undefined ? atual.corpo : novo.corpo } : novo));
      aoCarregar(novo);
    } catch (e) {
      falhou(e);
    }
  };

  const mudarProp = (pid: number, v: Valor) => {
    const antes = item.props[pid] ?? null;
    setItem({ ...item, props: { ...item.props, [pid]: v } });
    salvar({ props: { [pid]: v } }).then(() => {
      const nome = esquema.propriedades.find((p) => p.id === pid)?.nome ?? "Propriedade";
      avisar(`${nome} alterado.`, async () => { await api.atualizarItem(item.id, { props: { [pid]: antes } }); carregar(); });
    });
  };

  const anotar = async () => {
    if (!nota.trim()) return;
    try {
      await api.anotar(item.id, nota.trim());
      setNota("");
      carregar();
    } catch (e) {
      falhou(e);
    }
  };

  const duplicar = async () => {
    try {
      const props = Object.fromEntries(Object.entries(item.props).filter(([pid]) => noTipo.has(Number(pid))));
      const novo = await api.criarItem({
        titulo: `${item.titulo} (cópia)`,
        tipo_id: item.tipo_id,
        modelo_id: null,
        props,
        corpo: editorMd.current?.texto() ?? item.corpo ?? "",
      });
      avisar(`Cópia criada: #${novo.codigo}`);
      ir({ v: "item", id: novo.id });
    } catch (e) {
      falhou(e);
    }
  };

  // arrastar o nome de uma propriedade muda a ordem dela no tipo (vale para todos os itens dele); eventos de ponteiro
  const pegarProp = (p: Propriedade) => (e: React.PointerEvent) => {
    if (e.button !== 0 || !tipo) return;
    const y0 = e.clientY;
    let ativo = false;
    let alvo: number | null = null;
    const mover = (ev: PointerEvent) => {
      if (!ativo && Math.abs(ev.clientY - y0) < 6) return;
      if (!ativo) { ativo = true; setArrastandoProp(p.id); document.body.classList.add("arrastando-visao"); }
      const el = document.elementFromPoint(ev.clientX, ev.clientY)?.closest<HTMLElement>("[data-prop-ficha]");
      alvo = el ? Number(el.dataset.propFicha) : null;
      setSobreProp(alvo);
    };
    const fim = async () => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", fim);
      document.body.classList.remove("arrastando-visao");
      setArrastandoProp(null);
      setSobreProp(null);
      if (!ativo) return;
      acabouDeArrastar.current = true;
      setTimeout(() => (acabouDeArrastar.current = false), 0);
      if (alvo == null || alvo === p.id) return;
      const ids = props.map((x) => x.id).filter((id) => id !== p.id);
      ids.splice(Math.max(0, ids.indexOf(alvo)), 0, p.id);
      try {
        await Promise.all(ids.map((id, i) => api.porPropNoTipo(tipo.id, id, { ordem: i + 1 })));
        await aoMudarEsquema();
      } catch (er) {
        falhou(er);
      }
    };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", fim);
  };

  const linhaProp = (p: Propriedade, fora = false) => (
    <div key={p.id} style={{ display: "contents" }}>
      <div
        className={`prop-nome${sobreProp === p.id ? " soltar-antes" : ""}${arrastandoProp === p.id ? " arrastando" : ""}`}
        style={fora ? { opacity: 0.6 } : undefined}
        data-prop-ficha={fora ? undefined : p.id}
        onPointerDown={fora ? undefined : pegarProp(p)}
        title={fora ? undefined : "Clique: opções · arraste para mudar a ordem (vale para o tipo todo)"}
        onClick={(e) => { if (!acabouDeArrastar.current) setMenuProp({ ancora: e.currentTarget, prop: p }); }}
        onContextMenu={(e) => { e.preventDefault(); setMenuProp({ ancora: e.currentTarget, prop: p }); }}
      >
        <IconeEspecie especie={p.especie} /> {p.nome}
      </div>
      {p.especie === "lista" ? (
        <ListaDaFicha esquema={esquema} itens={item.listas?.[String(p.id)] ?? []} />
      ) : p.especie === "formula" ? (
        <div className="prop-valor calculada" title={`Fórmula: ${p.config?.expressao ?? ""}`}>
          {String((item.props as Record<string, unknown>)[String(p.id)] ?? "") || <span className="vazio">—</span>}
        </div>
      ) : (
        <ValorProp
          esquema={esquema}
          prop={p}
          tipoId={item.tipo_id}
          valor={valorDe(item, p)}
          proprio={item.codigo}
          aoMudar={(v) => mudarProp(p.id, v)}
          aoMudarEsquema={aoMudarEsquema}
        />
      )}
    </div>
  );

  return (
    <div className="pagina" ref={raizRef}>
      {arrastando && (
        <div className="soltar-aqui">
          <div>Solte para copiar para <code>insumos/</code> de <strong>#{item.codigo}</strong></div>
        </div>
      )}
      {item.apagado_em && (
        <div className="aviso-lixeira">
          <Trash2 size={15} /> Este documento está na lixeira desde {dataHora(item.apagado_em)}.
          <button
            className="btn"
            onClick={async () => {
              await api.restaurarItem(item.id).catch(falhou);
              avisar("Documento restaurado.");
              carregar();
            }}
          >
            <RotateCcw size={13} /> Restaurar
          </button>
        </div>
      )}
      {historico && (
        <Historico alvo={historico.alvo} id={historico.id} atual={historico.atual} aoFechar={() => setHistorico(null)} aoRestaurar={carregar} />
      )}
      <div className="pagina-cabeca">
        <div className="pagina-meta">
          <button
            className="id-item copiar"
            title="Copiar o código"
            onClick={() => navigator.clipboard.writeText(`#${item.codigo}`).then(() => avisar(`#${item.codigo} copiado.`))}
          >
            #{item.codigo}
          </button>
          <span className="ponto">·</span>
          <button className="meta-tipo" onClick={escolherTipo.abrir}>{tipo ? tipo.nome : "sem tipo"}</button>
          <span className="ponto">·</span>
          <span title="Criado em">criado {dataHora(item.criado_em)}</span>
          <span className="ponto">·</span>
          <span title="Última mudança">atualizado {dataHora(item.atualizado_em)}</span>
        </div>
        <div className="pagina-titulo-linha">
          <div className="pagina-icone">{tipo?.icone ?? "·"}</div>
          <Estrela item={item} tam={20} classe="estrela-pagina" aoMudar={(favorito) => setItem({ ...item, favorito })} />
          <textarea
            ref={tituloRef}
            className="titulo-grande"
            rows={1}
            placeholder="Sem título"
            value={item.titulo}
            onChange={(e) => setItem({ ...item, titulo: e.target.value })}
            onBlur={(e) => salvar({ titulo: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                (e.target as HTMLTextAreaElement).blur();
              }
            }}
          />
        </div>
        <div className="meta-acoes">
            {item.pasta && (
              <MenuPasta pasta={item.pasta} classe="btn">
                <FolderOpen size={14} /> Abrir pasta
              </MenuPasta>
            )}
            <button
              className="btn"
              title="Abre um agente (Claude, Codex...) num terminal aqui no atelier, dentro da pasta do documento. Cria a pasta se faltar."
              onClick={async (e) => {
                const botao = e.currentTarget;
                try {
                  const pasta = item.pasta ?? (await api.criarPasta(item.id)).pasta;
                  if (!item.pasta) carregar();
                  abrirTerminalEmbutido(pasta, "agente", `#${item.codigo}`, botao);
                } catch (e) {
                  falhou(e);
                }
              }}
            >
              <Bot size={14} /> Agente
            </button>
            <button
              className="btn"
              title="Ver e editar os arquivos do documento aqui, num painel à direita. Cria a pasta se faltar."
              onClick={async () => {
                try {
                  const pasta = item.pasta ?? (await api.criarPasta(item.id)).pasta;
                  if (!item.pasta) carregar();
                  abrirExplorador(pasta, undefined, `#${item.codigo} ${item.titulo || "Sem título"}`);
                } catch (e) {
                  falhou(e);
                }
              }}
            >
              <PanelRight size={14} /> Arquivos
            </button>
            <button className="btn" onClick={() => setHistorico({ alvo: "item", id: item.id, atual: editorMd.current?.texto() ?? item.corpo ?? "" })} title="Versões anteriores do texto">
              <History size={14} /> Histórico
            </button>
            {(item.conflitos_count ?? 0) > 0 && (
              <button
                type="button"
                className="btn btn-conflito"
                title="Há edição concorrente salva no histórico de versões. Clique para revisar."
                onClick={() => {
                  const notasConf = (item.notas ?? []).filter((n) => n.tem_conflito);
                  if ((item.conflitos_corpo ?? 0) > 0 || notasConf.length === 0) {
                    setHistorico({ alvo: "item", id: item.id, atual: editorMd.current?.texto() ?? item.corpo ?? "" });
                  } else {
                    const n = notasConf[0];
                    setHistorico({ alvo: "nota", id: n.id, atual: n.texto });
                  }
                }}
              >
                <AlertTriangle size={14} />
                {(item.conflitos_count ?? 0) > 1 ? `Conflito salvo (${item.conflitos_count})` : "Conflito salvo"}
              </button>
            )}
            <button className="btn" onClick={duplicar} title="Cria uma cópia com o mesmo tipo, propriedades e texto">
              <Copy size={14} /> Duplicar
            </button>
            <button className="btn" onClick={() => copiarLink(linkDoc(item.codigo))}
              title={`Copia ${linkDoc(item.codigo)}: colado na busca (Ctrl+P), clicado no Teams ou numa nota, abre este documento (em qualquer workspace)`}>
              <Link2 size={14} /> Copiar link
            </button>
            <button className="btn" onClick={() => novoSegredo({ documento: item.codigo })}
              title="Guardar uma senha, secret ou token no cofre, já ligado a este documento">
              <KeyRound size={14} /> Segredo
            </button>
            <button
              className="btn"
              onClick={() => abrirBancada({ id: item.id, titulo: item.titulo, icone: esquema.tipos.find((t) => t.id === item.tipo_id)?.icone })}
              title="Vai para a bancada deste documento: as janelas, terminais e agentes dele (Ctrl+Alt+PgUp / PgDn troca)"
            >
              <LayoutDashboard size={14} /> Bancada
            </button>
            <button className="btn" onClick={() => setExportando(true)} title="Markdown, HTML, PDF, Excel ou CSV, com os campos que você escolher">
              <FileDown size={14} /> Exportar
            </button>
            {exportando && (
              <Suspense fallback={null}>
                <Exportar esquema={esquema} ids={[item.id]} nome={item.titulo || item.codigo} aoFechar={() => setExportando(false)} />
              </Suspense>
            )}
        </div>
      </div>

      <div className="pagina-grade">
        <div className="pagina-texto">
          {conflitosCorpo > 0 && (
            <div className="aviso-lixeira md-aviso" role="alert">
              Você e o agente mexeram {conflitosCorpo > 1 ? `nas mesmas linhas (${conflitosCorpo} trechos marcados` : "na mesma linha (marcada"} em amarelo).
              <button
                type="button"
                className="btn"
                onClick={() => {
                  editorMd.current?.manterMeu();
                  conflitosCorpoRef.current = 0;
                  setConflitosCorpo(0);
                  const t = editorMd.current?.texto();
                  if (t !== undefined) {
                    corpoPendenteRef.current = t;
                    void salvarCorpoAgora(item.id, t);
                  }
                  editorMd.current?.focar();
                }}
              >
                Manter a minha
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => {
                  editorMd.current?.pegarDoAgente();
                  conflitosCorpoRef.current = 0;
                  setConflitosCorpo(0);
                  const t = editorMd.current?.texto();
                  if (t !== undefined && t === baseCorpoRef.current) {
                    corpoPendenteRef.current = null;
                  } else if (t !== undefined) {
                    corpoPendenteRef.current = t;
                    void salvarCorpoAgora(item.id, t);
                  }
                  editorMd.current?.focar();
                }}
              >
                Pegar a do agente
              </button>
            </div>
          )}
          <Suspense fallback={<div className="editor" />}>
            <EditorMarkdown
              key={item.id}
              modo="documento"
              inicial={item.corpo ?? ""}
              pasta={item.pasta ?? ""}
              oculto={false}
              api={editorMd}
              codigo={item.codigo}
              habilitarCofre
              aoMudar={agendarSalvarCorpo}
              aoConflito={(n) => {
                conflitosCorpoRef.current = n;
                setConflitosCorpo(n);
                if (n > 0) {
                  window.clearTimeout(timerCorpoRef.current);
                  timerCorpoRef.current = undefined;
                }
              }}
              aoSair={flushCorpo}
              aoMencao={(c) => abrirCodigo(c, ir)}
              aoEscolherArquivo={async () => {
                const { open } = await import("@tauri-apps/plugin-dialog");
                const r = await open({ multiple: true, title: "Escolher arquivo (vai para insumos/)" });
                const caminhos = Array.isArray(r) ? r : typeof r === "string" ? [r] : [];
                const rels = await trazerArquivos(item, caminhos);
                setRecargaArquivos((n) => n + 1);
                if (!item.pasta) carregar();
                return rels;
              }}
              relacionados={async () => {
                // os ligados a este (nos dois sentidos) e os que o citam, que têm pasta
                const ids = new Set<number>([
                  ...(item.relacionados ?? []).map((x) => x.id),
                  ...(item.referencias ?? []).map((x) => x.item.id),
                  ...(item.mencionado_em ?? []).map((x) => x.id),
                ]);
                ids.delete(item.id);
                const docs = await Promise.all([...ids].slice(0, 30).map((id) => api.item(id).catch(() => null)));
                return docs.filter((d): d is Item => !!d?.pasta).map((d): DocComPasta => ({
                  codigo: d.codigo, titulo: d.titulo, pasta: d.pasta!, icone: esquema.tipos.find((t) => t.id === d.tipo_id)?.icone,
                }));
              }}
              aoColarCaminhos={async (caminhos) => {
                const l = await trazerArquivosInteiros(item.id, caminhos);
                setRecargaArquivos((n) => n + 1);
                if (!item.pasta) carregar();
                return l;
              }}
              aoColarArquivo={async (f) => {
                try {
                  const agora = new Date().toISOString().slice(0, 19).replace(/[-:T]/g, "");
                  const ext = (f.type.split("/")[1] ?? "bin").replace("jpeg", "jpg").replace(/[^a-z0-9]/g, "");
                  const nome = f.name && !/^image\.\w+$/.test(f.name) ? f.name : `colado-${agora}.${ext}`;
                  const r = await api.colarArquivo(item.id, nome, await lerBase64(f));
                  avisar(`Guardado em insumos/: ${r.caminho.split(/[\\/]/).pop()}`);
                  setRecargaArquivos((n) => n + 1);
                  if (!item.pasta) carregar();
                  return r.caminho;
                } catch (e) {
                  falhou(e);
                  return null;
                }
              }}
              placeholder="Escreva aqui… (markdown: ## título, - lista, [ ] tarefa; cite outro documento com #código)"
            />
          </Suspense>

          <div className="secao-titulo">Linha do tempo</div>
          <div className="nova-nota">
            <textarea
              className="campo"
              rows={Math.min(6, Math.max(1, nota.split("\n").length))}
              placeholder="Anotar acompanhamento… (Enter anota, Shift+Enter quebra linha)"
              value={nota}
              onChange={(e) => setNota(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); anotar(); }
              }}
            />
            <button className="btn-icone" onClick={anotar} title="Anotar"><Send size={15} /></button>
          </div>
          <div className="linha-tempo">
            {item.notas?.map((n) => (
              <NotaLinha key={n.id} nota={n} ir={ir} aoMudar={carregar} aoHistorico={() => setHistorico({ alvo: "nota", id: n.id, atual: n.texto })} />
            ))}
          </div>
        </div>

        <aside className={`ficha${fichaRecolhida ? " recolhida" : ""}`}>
          <button className="ficha-titulo ficha-alternar" title={fichaRecolhida ? "Mostrar a ficha" : "Recolher a ficha (vale para todos os documentos)"} onClick={() => setFichaRecolhida((r) => !r)}>
            {fichaRecolhida ? <ChevronRight size={13} /> : <ChevronDown size={13} />} Ficha
          </button>
          {!fichaRecolhida && (<>
          <div className="props">
            <div className="prop-nome"><Layers size={14} strokeWidth={1.8} /> Tipo</div>
            <div className={`prop-valor${escolherTipo.ancora ? " editando" : ""}`} onClick={escolherTipo.abrir}>
              {tipo ? <span>{tipo.icone} {tipo.nome}</span> : <span className="vazio">Sem tipo</span>}
            </div>

            {props.map((p) => linhaProp(p))}

            <div className="prop-nome"><FolderOpen size={14} strokeWidth={1.8} /> Pasta</div>
            <PastaValor
              pasta={item.pasta}
              aoMudar={(pasta) => salvar({ pasta })}
              aoCriar={() => api.criarPasta(item.id).then(carregar).catch(falhou)}
            />
          </div>

          {tipo && (
            <div className="prop-acoes">
              <BotaoAdicionarProp onClick={addProp.abrir} />
            </div>
          )}

          <Relacoes esquema={esquema} item={item} />

          <SegredosDoDocumento codigo={item.codigo} />

          <Arquivos item={item} recarga={recargaArquivos} aoMudar={() => { carregar(); setRecargaArquivos((n) => n + 1); }} />

          {guardadas.length > 0 && (
            <div className="guardadas">
              <div className="ficha-titulo">Guardado de outros tipos</div>
              <div className="props">{guardadas.map((p) => linhaProp(p, true))}</div>
            </div>
          )}
          </>)}
        </aside>
      </div>

      {escolherTipo.ancora && (
        <Popover ancora={escolherTipo.ancora} aoFechar={escolherTipo.fechar} largura={240}>
          <div className="menu-rotulo">Este documento é um…</div>
          {esquema.tipos.map((t) => (
            <button
              key={t.id}
              className="menu-item"
              onClick={() => { escolherTipo.fechar(); salvar({ tipo_id: t.id }); }}
            >
              <span style={{ width: 18, textAlign: "center" }}>{t.icone}</span> {t.nome}
              {t.id === item.tipo_id && <span className="dir">✓</span>}
            </button>
          ))}
          <div className="menu-sep" />
          <div className="menu-rotulo">Para um tipo novo, crie no menu lateral (+)</div>
        </Popover>
      )}

      {addProp.ancora && tipo && (
        <AdicionarProp ancora={addProp.ancora} aoFechar={addProp.fechar} esquema={esquema} tipo={tipo} aoMudarEsquema={aoMudarEsquema} />
      )}

      {menuProp && (
        <MenuProp
          ancora={menuProp.ancora}
          aoFechar={() => setMenuProp(null)}
          prop={menuProp.prop}
          esquema={esquema}
          tipo={tipo && noTipo.has(menuProp.prop.id) ? tipo : undefined}
          aoMudarEsquema={aoMudarEsquema}
        />
      )}

    </div>
  );
}

function PastaValor({ pasta, aoMudar, aoCriar }: { pasta: string | null; aoMudar: (p: string | null) => void; aoCriar: () => void }) {
  const [editando, setEditando] = useState(false);
  if (editando) {
    const gravar = (s: string) => {
      setEditando(false);
      const v = s.trim().replace(/^"|"$/g, "") || null;
      if (v !== pasta) aoMudar(v);
    };
    return (
      <div className="prop-valor editando">
        <input
          className="inline"
          autoFocus
          placeholder="C:\projetos\..."
          defaultValue={pasta ?? ""}
          onBlur={(e) => gravar(e.currentTarget.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") gravar(e.currentTarget.value);
            if (e.key === "Escape") setEditando(false);
          }}
        />
      </div>
    );
  }
  return (
    <div className="prop-valor" onClick={() => setEditando(true)} style={{ gap: 6 }} title={pasta ?? "Clique para ligar uma pasta existente"}>
      {pasta ? (
        <>
          <span style={{ fontFamily: "var(--mono)", fontSize: 12, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {pasta.split(/[\\/]/).filter(Boolean).pop()}
          </span>
          <span style={{ marginLeft: "auto" }} onClick={(e) => e.stopPropagation()}>
            <MenuPasta pasta={pasta} classe="btn btn-pequeno">
              <FolderOpen size={13} /> Abrir
            </MenuPasta>
          </span>
        </>
      ) : (
        <>
          <span className="vazio">Nenhuma</span>
          <button
            className="btn"
            style={{ padding: "1px 8px", fontSize: 12.5, marginLeft: "auto" }}
            title="Cria itens/00042-titulo/ no workspace, com insumos, artefatos e rascunho"
            onClick={(e) => { e.stopPropagation(); aoCriar(); }}
          >
            <FolderPlus size={13} /> Criar
          </button>
        </>
      )}
    </div>
  );
}

const AGENTES = new Set(["Claude", "Codex", "Gemini", "Antigravity", "OpenCode", "Kiro", "Copilot", "Cursor", "Windsurf", "Zed", "Pi", "Agente"]);

/** Uma entrada da linha do tempo do item: data e hora sempre; dá para corrigir o texto ou apagar. */
function NotaLinha({ nota, ir, aoMudar, aoHistorico }: { nota: Nota; ir: (r: Rota) => void; aoMudar: () => void; aoHistorico: () => void }) {
  const [editando, setEditando] = useState(false);
  const [texto, setTexto] = useState(nota.texto);
  const [apagar, setApagar] = useState(false);
  const agente = AGENTES.has(nota.autor);
  const editar = () => { setTexto(nota.texto); setEditando(true); };
  const paraLixeira = async () => {
    await api.apagarNota(nota.id).catch(falhou);
    avisar("Anotação na lixeira.", async () => { await api.restaurarNota(nota.id); aoMudar(); });
    aoMudar();
  };

  const gravar = async () => {
    if (!texto.trim() || texto.trim() === nota.texto) return setEditando(false);
    try {
      await api.editarNota(nota.id, texto.trim());
      setEditando(false);
      aoMudar();
    } catch (e) {
      falhou(e);
    }
  };

  return (
    <div className="nota" onContextMenu={editando ? undefined : menuDe(() => [
      { rotulo: "Editar", icone: <Pencil size={14} />, ao: editar },
      (!!nota.editado_em || !!nota.tem_conflito) && { rotulo: "Ver versões anteriores", icone: <History size={14} />, ao: aoHistorico },
      { rotulo: "Mover para a lixeira", icone: <Trash2 size={14} />, perigo: true, confirmar: "Clique de novo: vai para a lixeira", ao: paraLixeira },
    ])}>
      <span className={`nota-ponto${agente ? " claude" : ""}`} />
      <div style={{ minWidth: 0 }}>
        <div className="nota-cabeca">
          <span className={`autor${agente ? " claude" : ""}`}>{nota.autor}</span>
          <span className="quando" title={nota.criado_em}>{dataHora(nota.criado_em)}</span>
          {nota.editado_em && (
            <button className="quando editada" title="Ver versões anteriores" onClick={aoHistorico}>· editada {dataHora(nota.editado_em)}</button>
          )}
          {nota.tem_conflito && (
            <button
              type="button"
              className="nota-conflito-selo"
              title="Há uma versão em conflito salva para esta nota. Clique para revisar."
              onClick={aoHistorico}
            >
              ⚠ Conflito
            </button>
          )}
          {!editando && (
            <span className="nota-acoes">
              <button className="mini-acao" title="Editar" onClick={editar}><Pencil size={12} /></button>
              <button
                className={`mini-acao${apagar ? " perigo" : ""}`}
                title={apagar ? "Clique de novo: vai para a lixeira" : "Mover para a lixeira"}
                onClick={async () => {
                  if (!apagar) { setApagar(true); window.setTimeout(() => setApagar(false), 3000); return; }
                  await paraLixeira();
                }}
              >
                <Trash2 size={12} />
              </button>
            </span>
          )}
        </div>
        {editando ? (
          <div className="nota-edicao">
            <textarea
              className="campo"
              autoFocus
              rows={Math.min(8, Math.max(2, texto.split("\n").length))}
              value={texto}
              onChange={(e) => setTexto(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); gravar(); }
                if (e.key === "Escape") setEditando(false);
              }}
            />
            <button className="mini-acao" title="Salvar (Enter)" onClick={gravar}><Check size={13} /></button>
            <button className="mini-acao" title="Cancelar (Esc)" onClick={() => setEditando(false)}><X size={13} /></button>
          </div>
        ) : (
          <div className="nota-texto"><ComMencoes texto={nota.texto} ir={ir} /></div>
        )}
      </div>
    </div>
  );
}

/** Lista dinâmica na ficha: os documentos ligados, com o status de cada um, e um "ver mais" depois dos primeiros. */
function ListaDaFicha({ esquema, itens }: { esquema: Esquema; itens: Item[] }) {
  if (!itens.length) return <div className="prop-valor"><span className="vazio">nenhum</span></div>;
  return <div className="prop-valor lista-dinamica"><ListaCurta itens={itens} esquema={esquema} /></div>;
}
