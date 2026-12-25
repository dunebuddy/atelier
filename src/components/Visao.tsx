import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link2 } from "lucide-react";
import { copiarLink, linkVisao } from "../links";
import {
  Activity, ArrowDown, ArrowUp, ArrowUpDown, FileDown, ChevronDown, ChevronLeft, ChevronRight, Columns3, Eye, EyeOff, Filter, Layers, List, MoreHorizontal, Pencil, Plus, Rows3, Search,
  SlidersHorizontal, Star, Table2, Trash2, X,
} from "lucide-react";
import { api, Esquema, FiltroData, FiltroSecao, FiltroVisao, intervaloData, Item, Layout, opcoesDe, Propriedade, propsDoTipo, SecaoVisao, Visao } from "../api";
import { falhou, Rota } from "../ui";
import { SeletorIcone } from "./SeletorIcone";
import { ordenarItens } from "../ordem";
import { datasDo, PERIODOS, rotuloIntervalo } from "../visao";
import { Kanban, ListaCompacta, Tabela } from "./Layouts";
import { LinhaDoTempo } from "./LinhaDoTempo";
import { Popover, usePopover } from "./Popover";
import { Etiqueta, IconeEspecie } from "./Valor";
import { useAoReaparecer, useVisivel } from "../visivel";
import { ouvirDados } from "../dados";
import { cronometro } from "../telemetria";

// só carrega quando o Paulo pede para exportar
const Exportar = lazy(() => import("./Exportar").then((m) => ({ default: m.Exportar })));

const LAYOUTS: { id: Layout; nome: string; icone: React.ReactNode }[] = [
  { id: "tabela", nome: "Tabela", icone: <Table2 size={15} /> },
  { id: "lista", nome: "Lista", icone: <List size={15} /> },
  { id: "kanban", nome: "Quadro", icone: <Columns3 size={15} /> },
  { id: "linha", nome: "Linha do tempo", icone: <Activity size={15} /> },
];

const AGRUPAVEL = new Set(["status", "selecao"]);
const NA_VISAO_GERAL = new Set(["status", "selecao", "data"]);

/** Tipos que a visão alcança (todos, se o filtro não diz). */
export function tiposDaVisao(e: Esquema, f: FiltroVisao) {
  return f.tipos?.length ? e.tipos.filter((t) => f.tipos!.includes(t.id)) : e.tipos;
}

/** Propriedades usadas pelos tipos da visão, na ordem em que aparecem. */
export function propsDaVisao(e: Esquema, f: FiltroVisao): Propriedade[] {
  const vistos = new Map<number, Propriedade>();
  for (const t of tiposDaVisao(e, f)) for (const p of propsDoTipo(e, t)) vistos.set(p.id, p);
  return [...vistos.values()];
}

export function ehHistorico(e: Esquema, it: Item) {
  const t = e.tipos.find((x) => x.id === it.tipo_id);
  return propsDoTipo(e, t)
    .filter((p) => p.especie === "status")
    .some((p) => opcoesDe(e, p, it.tipo_id).find((o) => o.nome === it.props[p.id])?.historico);
}

/**
 * O item aparece na visão? Com "esconder concluídos" ligado, o item em status de histórico sai — a não ser que o
 * filtro peça aquele status de propósito (filtrar Status = Feito tem de mostrar os feitos).
 */
/** Nome de uma coluna de ordem: propriedade ou fixa da tabela. */
function nomeDaColuna(e: Esquema, col: number | string) {
  if (col === "titulo") return "Título";
  if (col === "tipo") return "Tipo";
  if (col === "atualizado") return "Atualizado";
  return e.propriedades.find((p) => p.id === col)?.nome ?? "?";
}

/** O recorte de favoritos / recentes / abertos (do filtro da visão ou de uma seção). */
export function passaRecorte(e: Esquema, r: { favoritos?: boolean; recentes_dias?: number; abertos?: boolean }, it: Item) {
  if (r.favoritos && !it.favorito) return false;
  if (r.recentes_dias && Date.now() - new Date(it.atualizado_em).getTime() > r.recentes_dias * 86_400_000) return false;
  if (r.abertos && ehHistorico(e, it)) return false;
  return true;
}

/** O filtro de uma seção, conferido no documento carregado com as mesmas regras do núcleo (`sql_filtro`, em db.rs). */
export function passaFiltro(f: FiltroSecao, it: Item) {
  if ((f.tipos?.length || f.sem_tipo) && !(it.tipo_id == null ? f.sem_tipo : f.tipos?.includes(it.tipo_id))) return false;
  for (const [pid, aceitos] of Object.entries(f.props ?? {})) {
    if (aceitos.length && ![it.props[pid]].flat().some((x) => x != null && aceitos.includes(String(x)))) return false;
  }
  for (const [pid, fd] of Object.entries(f.datas ?? {})) {
    const valor = [it.props[pid]].flat().filter((x) => x != null && x !== "").map(String);
    const intervalo = intervaloData(fd);
    if (intervalo === "vazio") {
      if (valor.length) return false;
      continue;
    }
    const [de, ate] = intervalo.split("..");
    if (!valor.length || (de && valor[0] < de) || (ate && valor[0] > ate)) return false;
  }
  return true;
}

export function visivelNaVisao(e: Esquema, f: FiltroVisao, it: Item) {
  if (!passaRecorte(e, f, it)) return false;
  if (!f.esconder_historico || !ehHistorico(e, it)) return true;
  // só filtro de status conta como "pediu de propósito" (filtro de relação, ex. "Pai contém #x", não)
  return Object.entries(f.props ?? {}).some(([pid, valores]) =>
    valores.length > 0
    && e.propriedades.find((p) => String(p.id) === pid)?.especie === "status"
    && valores.includes(String(it.props[pid] ?? "")));
}

/** IDs das propriedades de fórmula realmente necessárias nesta visão (visíveis, filtradas, ordenadas ou agrupadas). */
export function formulasDaVisao(
  esquema: Esquema,
  v: Visao,
  colunas: Propriedade[],
  agruparPor: Propriedade | undefined,
): number[] {
  const idsFormula = new Set(
    esquema.propriedades.filter((p) => p.especie === "formula").map((p) => p.id),
  );
  if (idsFormula.size === 0) return [];
  const usadas = new Set<number>();
  const marcar = (id: unknown) => {
    const n = typeof id === "number" ? id : Number(id);
    if (Number.isInteger(n) && idsFormula.has(n)) usadas.add(n);
  };
  if (v.layout === "tabela" || v.layout === "lista") {
    for (const c of colunas) marcar(c.id);
  }
  const f = v.filtro ?? {};
  for (const [pid, vals] of Object.entries(f.props ?? {})) {
    if (vals.length > 0) marcar(pid);
  }
  for (const pid of Object.keys(f.datas ?? {})) marcar(pid);
  for (const s of v.config?.secoes ?? []) {
    for (const [pid, vals] of Object.entries(s.filtro?.props ?? {})) {
      if (vals.length > 0) marcar(pid);
    }
    for (const pid of Object.keys(s.filtro?.datas ?? {})) marcar(pid);
  }
  if (typeof v.config?.ordenar?.prop === "number") marcar(v.config.ordenar.prop);
  if (agruparPor) marcar(agruparPor.id);
  if (v.config?.agrupar_por != null) marcar(v.config.agrupar_por);
  return [...usadas].sort((a, b) => a - b);
}

export function VisaoTela({
  esquema, visao, salvar, ir, aoMudarEsquema, aoApagar, aoSalvarComo,
}: {
  esquema: Esquema;
  visao: Visao;
  /** null = visão avulsa (não salva) */
  salvar: ((d: Partial<Visao>) => void) | null;
  ir: (r: Rota) => void;
  aoMudarEsquema: () => Promise<void>;
  aoApagar?: () => void;
  /** visão avulsa: "Salvar como visão" guarda no menu com o filtro de agora */
  aoSalvarComo?: (v: Visao) => void;
}) {
  const [v, setV] = useState(visao);
  // só volta ao que veio de fora quando o conteúdo muda de verdade: a lista avulsa (consulta, lista do tipo) recebe um
  // objeto novo a cada redesenho do painel, e comparar pelo objeto desfazia o filtro e a ordem a cada clique fora
  useEffect(() => setV(visao), [JSON.stringify(visao)]); // eslint-disable-line react-hooks/exhaustive-deps
  const mudar = (d: Partial<Visao>) => {
    setV((x) => ({ ...x, ...d }));
    salvar?.(d);
  };
  const f = v.filtro ?? {};

  const [itens, setItens] = useState<Item[] | null>(null);
  const [busca, setBusca] = useState("");
  const [desloca, setDesloca] = useState(0);
  const [recarga, setRecarga] = useState(0);
  const [exportando, setExportando] = useState(false);
  const pFiltro = usePopover();
  const pAgrupar = usePopover();
  const pColunas = usePopover();
  const pMenu = usePopover();
  const pIcone = usePopover();
  const pOrdem = usePopover();
  const pSecoes = usePopover();
  const botaoSecoes = useRef<HTMLButtonElement>(null);
  /** a seção que o menu abre direto (o lápis no título dela); null = a lista de seções */
  const [secaoInicial, setSecaoInicial] = useState<number | null>(null);

  const periodo = f.periodo ?? (v.layout === "linha" ? "hoje" : null);
  const datas = periodo ? datasDo(periodo, desloca) : null;
  useEffect(() => setDesloca(0), [visao.id, periodo]);

  const props = propsDaVisao(esquema, f);
  const colunas: Propriedade[] = v.config?.colunas
    ? v.config.colunas.map((id) => esquema.propriedades.find((p) => p.id === id)).filter((p): p is Propriedade => !!p)
    : f.tipos?.length === 1 ? props : props.filter((p) => NA_VISAO_GERAL.has(p.especie));
  const agrupaveis = props.filter((p) => AGRUPAVEL.has(p.especie));
  const agruparPor = esquema.propriedades.find((p) => p.id === v.config?.agrupar_por) ?? agrupaveis.find((p) => p.especie === "status") ?? agrupaveis[0];
  const formulasNecessarias = formulasDaVisao(esquema, v, colunas, agruparPor);
  const formulasChave = formulasNecessarias.join(",");

  const carregar = useCallback(() => setRecarga((n) => n + 1), []);
  // a releitura de 15 s quase sempre traz o mesmo: só troca a lista (e redesenha) se algo mudou. Compara com a lista
  // da tela (não com a última lida), porque o quadro e a tabela também mexem nela por conta própria.
  // telemetria: da abertura da visão até a lista na tela (a linha do tempo carrega por conta própria e fica de fora)
  const visivel = useVisivel();
  const medindo = useRef<ReturnType<typeof cronometro> | null>(null);
  useEffect(() => { medindo.current = cronometro("abrir.visao", visivel); }, [visao.id]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (v.layout === "linha") return;
    const t = window.setTimeout(() => {
      api.itensDaVisao(f, datas, busca, formulasNecessarias)
        .then((novo) => {
          setItens((atual) => (atual && (atual === novo || JSON.stringify(atual) === JSON.stringify(novo)) ? atual : novo));
          medindo.current?.(`layout=${v.layout} itens=${novo.length}`);
          medindo.current = null;
        })
        .catch(falhou);
    }, busca ? 200 : 0);
    return () => window.clearTimeout(t);
  }, [JSON.stringify(f), datas?.de, datas?.ate, busca, v.layout, formulasChave, recarga]); // eslint-disable-line react-hooks/exhaustive-deps

  // o agente pode pedir para filtrar a visão aberta (MCP: tela filtrar): só a que está à vista
  useEffect(() => {
    if (!visivel) return;
    const f = (e: Event) => setBusca((e as CustomEvent<{ texto: string }>).detail.texto);
    window.addEventListener("atelier:filtrar", f);
    return () => window.removeEventListener("atelier:filtrar", f);
  }, [visivel]);

  // o agente pode mudar as coisas por fora: relê ao voltar para a janela, quando o banco muda (`atelier:dados`) e a cada 15 s (escondida, só ao reaparecer)
  useEffect(() => {
    if (!visivel) return;
    const o = ouvirDados(carregar, 1000);
    const t = window.setInterval(carregar, 15000);
    return () => { o.parar(); window.clearInterval(t); };
  }, [visivel, carregar]);
  useAoReaparecer(visivel, carregar);

  const ordenar = v.config?.ordenar;
  const visiveis = useMemo(() => {
    const l = (itens ?? []).filter((i) => visivelNaVisao(esquema, f, i));
    if (!ordenar) return l;
    // ordem fixa da visão (ex.: por prazo); sem valor vai para o fim
    return ordenarItens(esquema, l, ordenar.prop, ordenar.asc);
  }, [itens, f.esconder_historico, f.favoritos, f.recentes_dias, f.abertos, JSON.stringify(f.props), esquema, ordenar?.prop, ordenar?.asc]); // eslint-disable-line react-hooks/exhaustive-deps
  const secoes = (v.layout === "tabela" || v.layout === "lista") ? v.config?.secoes ?? [] : [];
  const escondidos = (itens?.length ?? 0) - visiveis.length;

  const unicoTipo = f.tipos?.length === 1 ? f.tipos[0] : null;

  const desenhar = (l: Item[]) => itens && (
    <>
      {v.layout === "tabela" && (
        <Tabela esquema={esquema} itens={l} colunas={colunas} mostrarTipo={unicoTipo == null} ir={ir} aoMudarEsquema={aoMudarEsquema} aoMudarItens={(n) => setItens(n)} todos={itens}
          larguras={v.config?.larguras}
          aoReordenar={(ids) => mudar({ config: { ...v.config, colunas: ids } })}
          ordem={ordenar ? { col: String(ordenar.prop), asc: ordenar.asc } : null}
          aoOrdenar={(o) => {
            // o clique no cabeçalho grava na visão, a mesma ordem do botão "Ordem"
            const { ordenar: _o, ...resto } = v.config ?? {};
            const fixa = o && ["titulo", "tipo", "atualizado"].includes(o.col);
            mudar({ config: o ? { ...resto, ordenar: { prop: fixa ? (o.col as "titulo" | "tipo" | "atualizado") : Number(o.col), asc: o.asc } } : resto });
          }}
          aoMudarLarguras={(lg) => {
            const { larguras: _l, ...resto } = v.config ?? {};
            mudar({ config: Object.keys(lg).length ? { ...resto, larguras: lg } : resto });
          }} />
      )}
      {v.layout === "lista" && <ListaCompacta esquema={esquema} itens={l} todos={itens} colunas={colunas} ir={ir} aoMudarItens={(n) => setItens(n)} />}
    </>
  );

  const filtrosAtivos = (f.tipos?.length ?? 0) + (f.sem_tipo ? 1 : 0) + Object.values(f.props ?? {}).filter((l) => l.length).length + (f.periodo ? 1 : 0) + Object.keys(f.datas ?? {}).length + (f.livres?.length ?? 0);

  return (
    <div className={`vista${v.layout === "tabela" ? " com-tabela" : ""}`}>
      <div className="vista-cabeca">
        <button className="tipo-chip grande" onClick={salvar ? pIcone.abrir : undefined} title={salvar ? "Trocar ícone" : undefined}>
          {v.icone || <Layers size={22} />}
        </button>
        <div style={{ flex: 1, minWidth: 0 }}>
          {salvar ? (
            <input
              key={visao.id + visao.nome}
              className="titulo-visao serif"
              defaultValue={v.nome}
              onBlur={(e) => e.target.value.trim() && e.target.value !== v.nome && mudar({ nome: e.target.value.trim() })}
              onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
            />
          ) : (
            <h1>{v.nome}</h1>
          )}
          <div className="vista-sub">
            {v.layout === "linha" ? "Linha do tempo" : itens ? `${visiveis.length} ${visiveis.length === 1 ? "documento" : "documentos"}` : "…"}
            {v.layout !== "linha" && escondidos > 0 && ` · ${escondidos} concluídos escondidos`}
          </div>
        </div>
        {salvar && aoApagar && (
          <button className="btn-icone" onClick={pMenu.abrir} title="Mais"><MoreHorizontal size={17} /></button>
        )}
        {!salvar && aoSalvarComo && (
          <button className="btn" onClick={() => aoSalvarComo(v)} title="Guardar esta lista no menu, com o filtro de agora">Salvar como visão</button>
        )}
      </div>

      <div className="vista-ferramentas">
        <div className="seletor-layout">
          {LAYOUTS.map((l) => (
            <button key={l.id} className={v.layout === l.id ? "ativo" : ""} onClick={() => mudar({ layout: l.id })} title={l.nome}>
              {l.icone} <span>{l.nome}</span>
            </button>
          ))}
        </div>
        {v.layout !== "linha" && (
          <label className="busca-local">
            <Search size={14} />
            <input placeholder="Buscar…" value={busca} onChange={(e) => setBusca(e.target.value)} />
          </label>
        )}
        <span className="espaco" />
        {datas && (
          <div className="navega-periodo">
            <button className="btn-icone" onClick={() => setDesloca((d) => d - 1)} title="Anterior"><ChevronLeft size={16} /></button>
            <button className="btn" onClick={() => setDesloca(0)} title="Voltar para o atual">{rotuloIntervalo(datas.de, datas.ate)}</button>
            <button className="btn-icone" onClick={() => setDesloca((d) => d + 1)} disabled={desloca >= 0} title="Próximo"><ChevronRight size={16} /></button>
          </div>
        )}
        {!v.fixa && (
          <button className={`btn${filtrosAtivos ? " com-filtro" : ""}`} onClick={pFiltro.abrir}>
            <Filter size={14} /> Filtro{filtrosAtivos ? ` · ${filtrosAtivos}` : ""}
          </button>
        )}
        {v.layout === "kanban" && agrupaveis.length > 0 && (
          <button className="btn" onClick={pAgrupar.abrir}><SlidersHorizontal size={14} /> Agrupar: {agruparPor?.nome}</button>
        )}
        {(v.layout === "tabela" || v.layout === "lista") && (
          <button className="btn" onClick={pColunas.abrir}><SlidersHorizontal size={14} /> Propriedades</button>
        )}
        {(v.layout === "tabela" || v.layout === "lista") && (
          <button ref={botaoSecoes} className="btn" onClick={(e) => { setSecaoInicial(null); pSecoes.abrir(e); }} title="Separar a lista em blocos, cada um com o seu filtro">
            <Rows3 size={14} /> Seções{secoes.length ? ` · ${secoes.length}` : ""}
          </button>
        )}
        {v.layout !== "linha" && (
          <button className="btn" onClick={pOrdem.abrir}>
            <ArrowUpDown size={14} /> {ordenar ? `${nomeDaColuna(esquema, ordenar.prop)} ${ordenar.asc ? "↑" : "↓"}` : "Ordem"}
          </button>
        )}
        {!v.fixa && v.layout !== "linha" && (f.esconder_historico || (itens ?? []).some((i) => ehHistorico(esquema, i))) && (
          <button
            className={`btn${f.esconder_historico ? " com-filtro" : ""}`}
            onClick={() => mudar({ filtro: { ...f, esconder_historico: !f.esconder_historico } })}
            title="Documentos em status que conta como concluído. A escolha fica guardada nesta visão."
          >
            {f.esconder_historico ? <Eye size={14} /> : <EyeOff size={14} />} {f.esconder_historico ? `Mostrar concluídos (${escondidos})` : "Esconder concluídos"}
          </button>
        )}
        {v.layout !== "linha" && (
          <button className="btn" onClick={() => setExportando(true)} disabled={!visiveis.length} aria-label="Exportar" title="Exportar os documentos desta visão (Markdown, HTML, PDF, Excel, CSV)">
            <FileDown size={14} />
          </button>
        )}
      </div>

      {v.layout === "linha" && datas && (
        <LinhaDoTempo esquema={esquema} filtro={f} de={datas.de} ate={datas.ate} ir={ir} recarga={recarga} capturar={desloca === 0 && (periodo === "hoje")} />
      )}
      {secoes.length > 0 && itens && (
        <div className="secoes-visao">
          {secoes.map((s, i) => (
            <SecaoDaVisao key={i + s.titulo} secao={s} itens={visiveis.filter((it) => passaRecorte(esquema, s, it) && passaFiltro(s.filtro ?? {}, it))} desenhar={(l) => desenhar(l)}
              aoEditar={() => { if (botaoSecoes.current) { setSecaoInicial(i); pSecoes.abrir({ currentTarget: botaoSecoes.current }); } }} />
          ))}
        </div>
      )}
      {secoes.length === 0 && desenhar(visiveis)}
      {v.layout === "kanban" && itens && (
        agruparPor ? (
          <Kanban esquema={esquema} itens={visiveis} agruparPor={agruparPor} tipoUnico={unicoTipo} tiposDaVisao={tiposDaVisao(esquema, f).map((t) => t.id)} mostrarHistorico={!f.esconder_historico} ir={ir} aoMudarItens={(l) => setItens(l)} todos={itens} />
        ) : (
          <div className="vazio-grande">Para ver em quadro, os tipos desta visão precisam de uma propriedade de seleção ou status.</div>
        )
      )}

      {exportando && (
        <Suspense fallback={null}>
          <Exportar esquema={esquema} ids={visiveis.map((i) => i.id)} nome={v.nome} aoFechar={() => setExportando(false)} />
        </Suspense>
      )}
      {pFiltro.ancora && <EditorFiltro esquema={esquema} filtro={f} aoMudar={(nf) => mudar({ filtro: nf })} ancora={pFiltro.ancora} aoFechar={pFiltro.fechar} />}

      {pSecoes.ancora && (
        <EditorSecoes esquema={esquema} filtro={f} secoes={secoes} inicial={secaoInicial} ancora={pSecoes.ancora} aoFechar={pSecoes.fechar}
          aoMudar={(l) => {
            const { secoes: _s, ...resto } = v.config ?? {};
            mudar({ config: l.length ? { ...resto, secoes: l } : resto });
          }} />
      )}

      {pAgrupar.ancora && (
        <Popover ancora={pAgrupar.ancora} aoFechar={pAgrupar.fechar} largura={230}>
          <div className="menu-rotulo">Colunas do quadro por</div>
          {agrupaveis.map((p) => (
            <button key={p.id} className="menu-item" onClick={() => { mudar({ config: { ...v.config, agrupar_por: p.id } }); pAgrupar.fechar(); }}>
              <IconeEspecie especie={p.especie} /> {p.nome}
              {agruparPor?.id === p.id && <span className="dir">✓</span>}
            </button>
          ))}
        </Popover>
      )}

      {pColunas.ancora && (
        <Popover ancora={pColunas.ancora} aoFechar={pColunas.fechar} largura={240}>
          <div className="menu-rotulo">Propriedades visíveis</div>
          {/* as visíveis primeiro, na ordem da tabela (arrastar o cabeçalho muda); depois as outras */}
          {[...colunas, ...props.filter((p) => !colunas.includes(p))].map((p) => {
            const marcada = colunas.some((c) => c.id === p.id);
            return (
              <label key={p.id} className="menu-item" style={{ cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={marcada}
                  style={{ accentColor: "var(--acento)" }}
                  onChange={() => {
                    // a ordem escolhida fica; a coluna nova entra no fim
                    const atual = colunas.map((c) => c.id);
                    mudar({ config: { ...v.config, colunas: marcada ? atual.filter((id) => id !== p.id) : [...atual, p.id] } });
                  }}
                />
                <IconeEspecie especie={p.especie} /> {p.nome}
              </label>
            );
          })}
          {(v.config?.colunas || v.config?.larguras) && (
            <>
              <div className="menu-sep" />
              <button className="menu-item" onClick={() => { const { colunas: _c, larguras: _l, ...resto } = v.config; mudar({ config: resto }); pColunas.fechar(); }}>
                Voltar ao padrão (colunas, ordem e larguras)
              </button>
            </>
          )}
        </Popover>
      )}

      {pOrdem.ancora && (
        <Popover ancora={pOrdem.ancora} aoFechar={pOrdem.fechar} largura={240}>
          <div className="menu-rotulo">Ordenar por</div>
          <button className="menu-item" onClick={() => { const { ordenar: _o, ...resto } = v.config ?? {}; mudar({ config: resto }); pOrdem.fechar(); }}>
            Última atualização {!ordenar && <span className="dir">✓</span>}
          </button>
          {props.filter((p) => ["data", "numero", "texto", "selecao", "status", "criado_em", "atualizado_em", "email", "telefone"].includes(p.especie)).map((p) => (
            <button key={p.id} className="menu-item" onClick={() => {
              const asc = ordenar?.prop === p.id ? !ordenar.asc : true;
              mudar({ config: { ...v.config, ordenar: { prop: p.id, asc } } });
              pOrdem.fechar();
            }}>
              <IconeEspecie especie={p.especie} /> {p.nome}
              {ordenar?.prop === p.id && <span className="dir">{ordenar.asc ? "↑" : "↓"}</span>}
            </button>
          ))}
        </Popover>
      )}

      {pMenu.ancora && aoApagar && (
        <Popover ancora={pMenu.ancora} aoFechar={pMenu.fechar} largura={250}>
          <div className="menu-rotulo">Grupo no menu</div>
          <input
            className="campo"
            placeholder="Sem grupo (ex.: Trabalho, Pessoal)"
            defaultValue={v.grupo ?? ""}
            onKeyDown={(e) => {
              if (e.key === "Enter") { mudar({ grupo: (e.target as HTMLInputElement).value.trim() || "" }); pMenu.fechar(); }
            }}
            onBlur={(e) => { if ((e.target.value.trim() || null) !== (v.grupo ?? null)) mudar({ grupo: e.target.value.trim() || "" }); }}
          />
          <div className="menu-sep" />
          <button className="menu-item" onClick={() => { pMenu.fechar(); copiarLink(linkVisao(v.nome)); }} title={linkVisao(v.nome)}>
            <Link2 size={14} /> Copiar link da visão
          </button>
          <button className="menu-item" style={{ color: "var(--t-red)" }} onClick={() => { pMenu.fechar(); aoApagar(); }}>
            <Trash2 size={14} /> Apagar esta visão
          </button>
          <div className="menu-rotulo">Os documentos não são apagados.</div>
        </Popover>
      )}

      {pIcone.ancora && (
        <SeletorIcone
          ancora={pIcone.ancora}
          aoFechar={pIcone.fechar}
          atual={v.icone}
          emUso={esquema.tipos.map((t) => t.icone).filter((x): x is string => !!x)}
          aoEscolher={(icone) => mudar({ icone })}
        />
      )}
    </div>
  );
}

function EditorFiltro({ ancora, aoFechar, filtro, aoMudar, esquema }: { esquema: Esquema; filtro: FiltroVisao; aoMudar: (f: FiltroVisao) => void; ancora: HTMLElement; aoFechar: () => void }) {
  return (
    <Popover ancora={ancora} aoFechar={aoFechar} largura={330}>
      <CamposFiltro esquema={esquema} filtro={filtro} aoMudar={aoMudar} />
      <div className="menu-sep" />
      <button className="menu-item" onClick={() => aoMudar({ esconder_historico: filtro.esconder_historico })}>Limpar filtros</button>
    </Popover>
  );
}

/** Os campos do filtro. Com `daVisao`, é o filtro de uma seção: só os tipos que a visão já alcança, e sem o que precisa
 *  de consulta (período com atividade, "tudo concluído" das relações). */
function CamposFiltro({ esquema, filtro, aoMudar, daVisao }: { esquema: Esquema; filtro: FiltroVisao; aoMudar: (f: FiltroVisao) => void; daVisao?: FiltroVisao }) {
  const f = filtro;
  const alcance: FiltroVisao = f.tipos?.length ? f : daVisao ?? f;
  const tipos = daVisao ? tiposDaVisao(esquema, daVisao) : esquema.tipos;
  const semTipo = !daVisao || !daVisao.tipos?.length || !!daVisao.sem_tipo;
  const props = propsDaVisao(esquema, alcance).filter((p) => ["status", "selecao", "multisselecao"].includes(p.especie));
  const datas = propsDaVisao(esquema, alcance).filter((p) => p.especie === "data");
  const relacoes = propsDaVisao(esquema, alcance).filter((p) => p.especie === "relacao");
  const mudarData = (pid: number, fd: FiltroData | null) => {
    const ds: Record<string, FiltroData> = { ...(f.datas ?? {}) };
    if (fd) ds[pid] = fd;
    else delete ds[pid];
    aoMudar({ ...f, datas: ds });
  };
  const alternarTipo = (id: number) => {
    const l = f.tipos ?? [];
    aoMudar({ ...f, tipos: l.includes(id) ? l.filter((x) => x !== id) : [...l, id] });
  };
  const alternarValor = (pid: number, valor: string) => {
    const atual = f.props?.[pid] ?? [];
    const novo = atual.includes(valor) ? atual.filter((x) => x !== valor) : [...atual, valor];
    const ps: Record<string, string[]> = { ...(f.props ?? {}), [pid]: novo };
    if (!novo.length) delete ps[pid];
    aoMudar({ ...f, props: ps });
  };
  const opcoesDaVisao = (p: Propriedade) => {
    const nomes = new Map<string, ReturnType<typeof opcoesDe>[number]>();
    for (const t of tiposDaVisao(esquema, alcance)) {
      if (!t.propriedades.some((x) => x.propriedade_id === p.id)) continue;
      for (const o of opcoesDe(esquema, p, t.id)) if (!nomes.has(o.nome)) nomes.set(o.nome, o);
    }
    return [...nomes.values()];
  };

  return (
    <>
      {(tipos.length > 1 || semTipo) && <><div className="menu-rotulo">Tipos</div>
      <div className="filtro-chips">
        {tipos.map((t) => (
          <button key={t.id} className={`chip${f.tipos?.includes(t.id) ? " ligado" : ""}`} onClick={() => alternarTipo(t.id)}>
            {t.icone} {t.nome}
          </button>
        ))}
        {semTipo && <button className={`chip${f.sem_tipo ? " ligado" : ""}`} onClick={() => aoMudar({ ...f, sem_tipo: !f.sem_tipo })}>· Sem tipo</button>}
      </div></>}
      {!daVisao && <><div className="menu-rotulo">Período (com atividade)</div>
      <div className="filtro-chips">
        <button className={`chip${!f.periodo ? " ligado" : ""}`} onClick={() => aoMudar({ ...f, periodo: null })}>Sempre</button>
        {PERIODOS.map((p) => (
          <button key={p.id} className={`chip${f.periodo === p.id ? " ligado" : ""}`} onClick={() => aoMudar({ ...f, periodo: p.id })}>{p.nome}</button>
        ))}
      </div></>}
      {datas.map((p) => {
        const fd = f.datas?.[p.id];
        const chip = (rotulo: string, novo: FiltroData | null, ligado: boolean) => (
          <button key={rotulo} className={`chip${ligado ? " ligado" : ""}`} onClick={() => mudarData(p.id, novo)}>{rotulo}</button>
        );
        return (
          <div key={p.id}>
            <div className="menu-rotulo">{p.nome}</div>
            <div className="filtro-chips">
              {chip("Qualquer", null, !fd)}
              {chip("Vencidos", { modo: "vencidos" }, fd?.modo === "vencidos")}
              {chip("Hoje", { modo: "hoje" }, fd?.modo === "hoje")}
              {chip("Esta semana", { modo: "semana" }, fd?.modo === "semana")}
              {chip("Sem data", { modo: "sem" }, fd?.modo === "sem")}
              <span className={`chip chip-dias${fd?.modo === "proximos" ? " ligado" : ""}`} onClick={() => fd?.modo !== "proximos" && mudarData(p.id, { modo: "proximos", dias: 7, com_vencidos: true })}>
                Próximos
                <input
                  type="number"
                  min={1}
                  value={fd?.modo === "proximos" ? fd.dias ?? 7 : 7}
                  onClick={(e) => e.stopPropagation()}
                  onChange={(e) => mudarData(p.id, { modo: "proximos", dias: Math.max(1, Number(e.target.value) || 1), com_vencidos: fd?.com_vencidos ?? true })}
                />
                dias
              </span>
              {fd?.modo === "proximos" && (
                <label className="chip" style={{ cursor: "pointer" }}>
                  <input type="checkbox" checked={!!fd.com_vencidos} onChange={(e) => mudarData(p.id, { ...fd, com_vencidos: e.target.checked })} style={{ accentColor: "var(--acento)", marginRight: 4 }} />
                  e os vencidos
                </label>
              )}
            </div>
          </div>
        );
      })}
      {relacoes.map((p) => {
        const fd = f.datas?.[p.id];
        const livre = !!f.livres?.includes(p.id);
        return (
          <div key={p.id}>
            <div className="menu-rotulo">{p.nome}</div>
            <div className="filtro-chips">
              <button className={`chip${!fd && !livre ? " ligado" : ""}`} onClick={() => { mudarData(p.id, null); }}>Qualquer</button>
              <button className={`chip${fd?.modo === "preenchido" ? " ligado" : ""}`} onClick={() => mudarData(p.id, { modo: "preenchido" })}>Preenchida</button>
              <button className={`chip${fd?.modo === "sem" ? " ligado" : ""}`} onClick={() => mudarData(p.id, { modo: "sem" })}>Vazia</button>
              {!daVisao && <button
                className={`chip${livre ? " ligado" : ""}`}
                title="Todos os documentos ligados aqui já estão concluídos, ou não há nenhum. Ex.: em Bloqueado por, o que pode andar agora."
                onClick={() => aoMudar({ ...f, livres: livre ? (f.livres ?? []).filter((x) => x !== p.id) : [...(f.livres ?? []), p.id] })}
              >
                Tudo concluído
              </button>}
              {/* "contém #código" (vem das visões abertas a partir de um item) */}
              {(f.props?.[p.id] ?? []).map((cod) => (
                <button key={cod} className="chip ligado" title="Tirar do filtro" onClick={() => alternarValor(p.id, cod)}>contém #{cod} ×</button>
              ))}
            </div>
          </div>
        );
      })}
      {props.map((p) => {
        const ops = opcoesDaVisao(p);
        if (!ops.length) return null;
        return (
          <div key={p.id}>
            <div className="menu-rotulo">{p.nome}</div>
            <div className="filtro-chips">
              {ops.map((o) => (
                <button key={o.nome} className={`chip-tag${f.props?.[p.id]?.includes(o.nome) ? " ligado" : ""}`} onClick={() => alternarValor(p.id, o.nome)}>
                  <Etiqueta opcao={o} status={p.especie === "status"} />
                </button>
              ))}
            </div>
          </div>
        );
      })}
    </>
  );
}

/** Seções prontas, para quem quer só separar as favoritas do resto. */
const FAVORITAS: SecaoVisao = { titulo: "Favoritas", favoritos: true, limite: 0 };
const TODAS: SecaoVisao = { titulo: "Todas", limite: 0 };
const semRecorte = (s: SecaoVisao) =>
  !s.favoritos && !s.recentes_dias && !s.abertos && !s.filtro?.tipos?.length && !s.filtro?.sem_tipo
  && !Object.keys(s.filtro?.props ?? {}).length && !Object.keys(s.filtro?.datas ?? {}).length;

/** O menu das seções: a lista (criar, mudar a ordem, apagar) e, dentro de uma, o nome e o filtro dela. */
function EditorSecoes({ esquema, filtro, secoes, inicial, aoMudar, ancora, aoFechar }: {
  esquema: Esquema; filtro: FiltroVisao; secoes: SecaoVisao[]; inicial: number | null; aoMudar: (s: SecaoVisao[]) => void; ancora: HTMLElement; aoFechar: () => void;
}) {
  const [editando, setEditando] = useState(inicial);
  const trocar = (i: number, s: SecaoVisao) => aoMudar(secoes.map((x, n) => (n === i ? s : x)));
  const mover = (i: number, para: number) => {
    const l = [...secoes];
    l.splice(para, 0, ...l.splice(i, 1));
    aoMudar(l);
  };
  const tirar = (i: number) => aoMudar(secoes.filter((_, n) => n !== i));
  const nova = () => {
    const s: SecaoVisao = { titulo: "Nova seção", limite: 0 };
    // a primeira vem com "Todas" embaixo, para nenhum documento sumir da visão
    if (!secoes.length) { aoMudar([s, TODAS]); setEditando(0); return; }
    // entra antes da "Todas", quando ela é a última
    const i = semRecorte(secoes[secoes.length - 1]) ? secoes.length - 1 : secoes.length;
    aoMudar([...secoes.slice(0, i), s, ...secoes.slice(i)]);
    setEditando(i);
  };

  const s = editando == null ? undefined : secoes[editando];
  if (editando != null && s) {
    const mudar = (d: Partial<SecaoVisao>) => trocar(editando, { ...s, ...d });
    const f: FiltroVisao = s.filtro ?? {};
    return (
      <Popover key="uma" ancora={ancora} aoFechar={aoFechar} largura={330}>
        <button className="menu-item" onClick={() => setEditando(null)}><ChevronLeft size={14} /> Todas as seções</button>
        <NomeSecao key={editando} nome={s.titulo} aoMudar={(titulo) => mudar({ titulo })} />
        <div className="menu-rotulo">Mostrar só</div>
        <div className="filtro-chips">
          <button className={`chip${s.favoritos ? " ligado" : ""}`} onClick={() => mudar({ favoritos: !s.favoritos || undefined })}>Favoritos</button>
          <button className={`chip${s.abertos ? " ligado" : ""}`} title="Sem os que estão num status que conta como concluído" onClick={() => mudar({ abertos: !s.abertos || undefined })}>Não concluídos</button>
          <span className={`chip chip-dias${s.recentes_dias ? " ligado" : ""}`} onClick={() => mudar({ recentes_dias: s.recentes_dias ? undefined : 7 })}>
            Mexidos nos últimos
            <input type="number" min={1} value={s.recentes_dias ?? 7} onClick={(e) => e.stopPropagation()} onChange={(e) => mudar({ recentes_dias: Math.max(1, Number(e.target.value) || 1) })} />
            dias
          </span>
        </div>
        <CamposFiltro esquema={esquema} filtro={f} daVisao={filtro} aoMudar={({ tipos, sem_tipo, props, datas }) => mudar({ filtro: { tipos, sem_tipo, props, datas } })} />
        <div className="menu-rotulo">Quantos aparecem antes do “ver mais”</div>
        <div className="filtro-chips">
          {[5, 10, 25, 0].map((n) => (
            <button key={n} className={`chip${(s.limite ?? 10) === n ? " ligado" : ""}`} onClick={() => mudar({ limite: n })}>{n || "Todos"}</button>
          ))}
        </div>
        <div className="menu-sep" />
        <button className="menu-item" style={{ color: "var(--t-red)" }} onClick={() => { tirar(editando); setEditando(null); }}><Trash2 size={14} /> Apagar esta seção</button>
      </Popover>
    );
  }
  return (
    <Popover key="lista" ancora={ancora} aoFechar={aoFechar} largura={300}>
      <div className="menu-rotulo">Seções (tabela e lista)</div>
      {secoes.map((x, i) => (
        <div key={i} className="secao-item">
          <button className="menu-item" title="Mudar o nome e o filtro" onClick={() => setEditando(i)}><span>{x.titulo}</span></button>
          <button className="btn-icone" title="Subir" disabled={i === 0} onClick={() => mover(i, i - 1)}><ArrowUp size={13} /></button>
          <button className="btn-icone" title="Descer" disabled={i === secoes.length - 1} onClick={() => mover(i, i + 1)}><ArrowDown size={13} /></button>
          <button className="btn-icone" title="Apagar a seção" onClick={() => tirar(i)}><X size={13} /></button>
        </div>
      ))}
      {secoes.length > 0 && <div className="menu-sep" />}
      <button className="menu-item" onClick={nova}><Plus size={14} /> Nova seção com filtro</button>
      {!secoes.length && <button className="menu-item" onClick={() => { aoMudar([FAVORITAS, TODAS]); aoFechar(); }}><Star size={14} /> Favoritas e todas</button>}
      {secoes.length > 0 && !secoes.some((x) => x.favoritos) && <button className="menu-item" onClick={() => aoMudar([FAVORITAS, ...secoes])}><Star size={14} /> Seção de favoritas</button>}
      {secoes.length > 0 && !secoes.some(semRecorte) && <button className="menu-item" onClick={() => aoMudar([...secoes, TODAS])}><List size={14} /> Seção com todas</button>}
      {secoes.length > 0 && <button className="menu-item" onClick={() => { aoMudar([]); aoFechar(); }}><X size={14} /> Sem seções (uma lista só)</button>}
    </Popover>
  );
}

/** O nome da seção: grava ao sair do campo, no Enter e também quando o menu fecha com ele ainda aberto. */
function NomeSecao({ nome, aoMudar }: { nome: string; aoMudar: (n: string) => void }) {
  const [texto, setTexto] = useState(nome);
  const agora = useRef({ texto, nome, aoMudar });
  agora.current = { texto, nome, aoMudar };
  const gravar = () => {
    const { texto: t, nome: n, aoMudar: m } = agora.current;
    if (t.trim() && t.trim() !== n) m(t.trim());
  };
  useEffect(() => () => gravar(), []); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <input className="campo" aria-label="Nome da seção" placeholder="Nome da seção" value={texto} autoFocus onFocus={(e) => e.target.select()}
      onChange={(e) => setTexto(e.target.value)} onBlur={gravar} onKeyDown={(e) => e.key === "Enter" && gravar()} />
  );
}

/** Uma seção da visão: título (recolhível), quantos são, e os primeiros N com "ver mais". */
function SecaoDaVisao({ secao, itens, desenhar, aoEditar }: { secao: SecaoVisao; itens: Item[]; desenhar: (l: Item[]) => React.ReactNode; aoEditar: () => void }) {
  const [aberta, setAberta] = useState(true);
  const [todos, setTodos] = useState(false);
  const limite = secao.limite ?? 10;
  const vistos = !todos && limite > 0 ? itens.slice(0, limite) : itens;
  return (
    <section className="secao-visao">
      <div className="secao-visao-cabeca"><button className="secao-visao-titulo" onClick={() => setAberta((a) => !a)}>
        {aberta ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        <span>{secao.titulo}</span>
        <span className="secao-visao-conta">{itens.length}</span>
      </button>
      <button className="btn-icone" title="Mudar o nome e o filtro desta seção" onClick={aoEditar}><Pencil size={13} /></button></div>
      {aberta && (itens.length ? (
        <>
          {desenhar(vistos)}
          {limite > 0 && itens.length > limite && (
            <button className="rel-mais" onClick={() => setTodos((t) => !t)}>{todos ? "ver menos" : `ver mais ${itens.length - limite}`}</button>
          )}
        </>
      ) : <div className="secao-visao-vazia">Nenhum.</div>)}
    </section>
  );
}
