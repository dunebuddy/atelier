// A barra da caixa de texto: os dropdowns de permissão e modo (SeletorOpcao) e o de modelo, esforço e opções extras
// (SeletorModelo). O que aparece sai do que o agente anuncia; o que ele não oferece não aparece.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { Check, ChevronDown, ChevronRight, FastForward, SlidersHorizontal, Sparkles } from "lucide-react";
import { nomeDo, type AgenteId } from "./agentes";
import { Seletor } from "../Seletor";

// ---------- o que o agente anuncia ----------

interface Anunciado { value: string; name: string; description?: string }
export interface OpcaoConfig { id: string; name: string; category?: string; type?: string; currentValue?: unknown; options?: Anunciado[] | { group?: string; options: Anunciado[] }[] }
export interface EstadoOpcoes {
  opcoes?: OpcaoConfig[];
  modelos?: { availableModels: { modelId: string; name: string; description?: string }[]; currentModelId: string };
  /** o que foi escolhido nesta conversa, por agente (o núcleo reaplica quando a sessão reabre) */
  escolhas?: Record<string, Record<string, unknown>>;
}

interface Valor { valor: string; nome: string; nota?: string }
interface Grupo { config: string; nome: string; atual: string; lista: Valor[] }

const NOMES_OPCAO: Record<string, string> = { speed: "Modo rápido", fast: "Modo rápido", agent: "Agente" };
const NOMES_VALOR: Record<string, string> = {
  off: "Desligado", on: "Ligado", default: "Padrão", none: "Nenhum", minimal: "Mínimo", low: "Baixo", medium: "Médio", high: "Alto", xhigh: "Muito alto", max: "Máximo",
};
// as descrições que o Claude Code manda em inglês; as outras aparecem como vieram
const NOTAS: Record<string, string> = {
  "For complex work and everyday tasks": "Trabalho complexo e do dia a dia", "For your toughest challenges": "Os desafios mais difíceis",
  "Most efficient for simpler tasks": "Tarefas simples, gasta menos", "Fastest for quick answers": "Respostas rápidas",
};

const planos = (o: OpcaoConfig): Anunciado[] => (o.options ?? []).flatMap((x) => ("options" in x ? x.options : [x]));
const eEsforco = (o: OpcaoConfig) => o.category === "thought_level" || o.id === "effort";

/** Separa o anunciado em modelo, esforço, liga/desliga e listas. A permissão e o planejar ficam nos outros botões. */
function separar(e: EstadoOpcoes) {
  let modelo: Grupo | null = null, esforco: Grupo | null = null;
  const chaves: Grupo[] = [], listas: Grupo[] = [];
  for (const o of e.opcoes ?? []) {
    const l = planos(o);
    const atual = String(o.currentValue ?? "");
    if (o.category === "model" || o.id === "model") {
      modelo = { config: o.id, nome: "Modelo", atual, lista: l.map((x) => ({ valor: x.value, nome: x.value === "default" ? "Padrão" : x.name, nota: NOTAS[x.description ?? ""] ?? x.description })) };
      continue;
    }
    if (o.category === "mode" || o.id === "mode" || o.category === "permissions" || l.some((x) => x.value === "plan") || l.length < 2) continue;
    const g: Grupo = { config: o.id, nome: NOMES_OPCAO[o.category ?? ""] ?? NOMES_OPCAO[o.id] ?? o.name, atual, lista: l.map((x) => ({ valor: x.value, nome: NOMES_VALOR[x.value] ?? x.name, nota: x.description })) };
    if (eEsforco(o)) esforco = g;
    else if (l.length === 2 && l.every((x) => x.value === "on" || x.value === "off")) chaves.push(g);
    else listas.push(g);
  }
  if (!modelo && e.modelos?.availableModels?.length) {
    modelo = { config: "_modelo", nome: "Modelo", atual: e.modelos.currentModelId, lista: e.modelos.availableModels.map((m) => ({ valor: m.modelId, nome: m.name, nota: m.description })) };
  }
  return { modelo, esforco, chaves, listas };
}

/** As opções anunciadas; antes da primeira mensagem, as da última conversa com este agente (`deAntes`), só com as
 *  escolhas feitas nesta: o valor atual da outra conversa não vale aqui. */
function useOpcoes(agente: AgenteId, estado: EstadoOpcoes) {
  const { opcoes, modelos, escolhas } = estado;
  const anunciou = !!opcoes?.length || !!modelos?.availableModels?.length;
  const chave = `atelier.conversa.opcoes.${agente}`;
  useEffect(() => {
    if (anunciou) try { localStorage.setItem(chave, JSON.stringify({ opcoes, modelos })); } catch { /* sem espaço: só não lembra */ }
  }, [anunciou, chave, opcoes, modelos]);
  return useMemo(() => {
    if (anunciou) return { ...separar({ opcoes, modelos }), deAntes: false };
    let g: EstadoOpcoes = {};
    try { g = JSON.parse(localStorage.getItem(chave) ?? "{}"); } catch { /* estragado: como se não houvesse */ }
    const s = separar(g);
    const limpo = (x: Grupo) => ({ ...x, atual: String(escolhas?.[agente]?.[x.config] ?? "") });
    return { modelo: s.modelo && limpo(s.modelo), esforco: s.esforco && limpo(s.esforco), chaves: s.chaves.map(limpo), listas: s.listas.map(limpo), deAntes: true };
  }, [anunciou, opcoes, modelos, escolhas, agente, chave]);
}

// ---------- peças ----------

/** A roda do mouse em cima de `ref` anda um passo por clique da roda (+1 para baixo). No touchpad, que manda muitos
 *  pedacinhos, junta até dar um passo. O onWheel do React é passivo e não deixa segurar a rolagem da página. */
function useRoda(ref: RefObject<HTMLElement | null>, andar: (d: number) => void) {
  const f = useRef(andar);
  f.current = andar;
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    let soma = 0, ultimo = 0, mudou = 0;
    const roda = (e: WheelEvent) => {
      if (!e.deltaY || e.ctrlKey) return;
      e.preventDefault();
      const agora = performance.now();
      if (agora - ultimo > 200) soma = 0;
      ultimo = agora;
      soma += e.deltaMode === 0 ? e.deltaY : e.deltaY * 40;
      if (Math.abs(soma) < 40 || agora - mudou < 180) return;
      f.current(Math.sign(soma));
      soma = 0;
      mudou = agora;
    };
    el.addEventListener("wheel", roda, { passive: false });
    return () => el.removeEventListener("wheel", roda);
  }, [ref]);
}

/** Aberto ou fechado: fecha ao clicar fora e com Esc. O Esc não segue adiante, porque na caixa ele para o agente. */
function useAberto(aoFechar: () => void) {
  const [aberto, setAberto] = useState(false);
  const caixa = useRef<HTMLDivElement>(null);
  const f = useRef(aoFechar);
  f.current = aoFechar;
  useEffect(() => {
    if (!aberto) return;
    const fora = (e: MouseEvent) => { if (!caixa.current?.contains(e.target as Node)) setAberto(false); };
    const esc = (e: KeyboardEvent) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setAberto(false); f.current(); } };
    window.addEventListener("mousedown", fora);
    window.addEventListener("keydown", esc, true);
    return () => { window.removeEventListener("mousedown", fora); window.removeEventListener("keydown", esc, true); };
  }, [aberto]);
  return { aberto, setAberto, caixa };
}

// ---------- permissão e modo ----------

export interface OpcaoModo { valor: string; nome: string; nota: string; icone: ReactNode; cor: "orange" | "blue" | "purple" | "green" | "gray" }

/** Um botão que mostra a opção atual: clicar abre a lista, a roda do mouse passa de uma para outra (para nas pontas).
 *  Um modo novo é só mais um item em `opcoes`. */
export function SeletorOpcao({
  titulo, opcoes, atual, mudar, aoFechar, desabilitado = false, motivoDesabilitado,
}: {
  titulo: string; opcoes: OpcaoModo[]; atual: string; mudar: (v: string) => void; aoFechar: () => void;
  desabilitado?: boolean; motivoDesabilitado?: string;
}) {
  const { aberto, setAberto, caixa } = useAberto(aoFechar);
  const i = Math.max(0, opcoes.findIndex((x) => x.valor === atual));
  const o = opcoes[i];
  const andar = (d: number) => {
    if (desabilitado) return;
    const n = opcoes[i + d];
    if (n) mudar(n.valor);
  };
  useRoda(caixa, andar);
  return (
    <div className="cvo" ref={caixa} onKeyDown={(e) => {
      if (!desabilitado && aberto && (e.key === "ArrowDown" || e.key === "ArrowUp")) { e.preventDefault(); andar(e.key === "ArrowDown" ? 1 : -1); }
    }}>
      <button
        className={`cv-modo ${o.cor}`}
        disabled={desabilitado}
        onClick={() => !desabilitado && setAberto(!aberto)}
        aria-haspopup="listbox"
        aria-expanded={!desabilitado && aberto}
        title={desabilitado ? (motivoDesabilitado ?? `${titulo}: indisponível agora`) : `${titulo}: ${o.nome}. ${o.nota} (clique para ver as opções ou gire a roda do mouse)`}
      >
        {o.icone}<span className="cvo-nome">{o.nome}</span><ChevronDown size={11} className="cvo-seta" />
      </button>
      {!desabilitado && aberto && (
        <div className="cvo-lista" role="listbox" aria-label={titulo}>
          <div className="cvm-rotulo">{titulo}</div>
          {opcoes.map((x) => (
            <button key={x.valor} role="option" aria-selected={x === o} className={`cvo-item ${x.cor}${x === o ? " atual" : ""}`}
              onClick={() => { if (x !== o) mudar(x.valor); setAberto(false); aoFechar(); }}>
              <span className="cvo-ic">{x.icone}</span>
              <span className="cvo-texto"><b>{x.nome}</b><span>{x.nota}</span></span>
              {x === o && <Check size={14} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

// ---------- modelo, esforço e extras ----------

const A_VISTA = 5;
const ALTURA = 460;

const Icone = ({ g }: { g: Grupo }) => {
  const I = g.nome === NOMES_OPCAO.fast ? FastForward : g.config === "ultracode" ? Sparkles : SlidersHorizontal;
  return <I size={13} className="cvm-ic" />;
};

export function SeletorModelo({ agente, estado, opcao, aoFechar }: { agente: AgenteId; estado: EstadoOpcoes; opcao: (config: string, valor: string) => void; aoFechar: () => void }) {
  const { aberto, setAberto, caixa } = useAberto(aoFechar);
  const botao = useRef<HTMLButtonElement>(null);
  const [todos, setTodos] = useState(false);
  const anunciado = useOpcoes(agente, estado);

  // a escolha aparece na hora e vai ao agente quando a mão para: a barrinha e a roda passam por vários valores
  const [escolhido, setEscolhido] = useState<Record<string, string>>({});
  const timers = useRef<Record<string, { mandar: number; desistir: number; valor: string }>>({});
  const mandar = useRef(opcao);
  mandar.current = opcao;
  const soltar = useCallback((config: string) => setEscolhido(({ [config]: _, ...resto }) => resto), []);
  const mudar = (config: string, valor: string) => {
    setEscolhido((x) => ({ ...x, [config]: valor }));
    const t = timers.current[config];
    if (t) { clearTimeout(t.mandar); clearTimeout(t.desistir); }
    timers.current[config] = {
      valor,
      mandar: window.setTimeout(() => { timers.current[config].mandar = 0; mandar.current(config, valor); }, 300),
      // o agente recusou ou não respondeu: volta a mostrar o que vale de verdade
      desistir: window.setTimeout(() => { delete timers.current[config]; soltar(config); }, 20000),
    };
  };
  // o agente confirmou: a escolha local sai de cena
  useEffect(() => {
    const { modelo, esforco, chaves, listas, deAntes } = anunciado;
    if (deAntes) return;
    for (const g of [modelo, esforco, ...chaves, ...listas]) {
      const t = g && timers.current[g.config];
      if (g && t && !t.mandar && t.valor === g.atual) { clearTimeout(t.desistir); delete timers.current[g.config]; soltar(g.config); }
    }
  }, [anunciado, soltar]);
  // saiu da tela antes dos 300 ms: manda o que faltou
  useEffect(() => () => {
    for (const [config, t] of Object.entries(timers.current)) { clearTimeout(t.desistir); if (t.mandar) { clearTimeout(t.mandar); mandar.current(config, t.valor); } }
    timers.current = {};
  }, []);
  const com = (g: Grupo): Grupo => ({ ...g, atual: escolhido[g.config] ?? g.atual });

  const modelo = anunciado.modelo && com(anunciado.modelo);
  const esforco = anunciado.esforco && com(anunciado.esforco);
  const chaves = anunciado.chaves.map(com);
  const listas = anunciado.listas.map(com);
  const niveis = esforco?.lista.filter((x) => x.valor !== "default") ?? [];
  const nivel = niveis.findIndex((x) => x.valor === esforco?.atual);
  const irAoNivel = (k: number) => { const n = niveis[Math.max(0, Math.min(niveis.length - 1, k))]; if (esforco && n && n.valor !== esforco.atual) mudar(esforco.config, n.valor); };
  useRoda(botao, (d) => irAoNivel(nivel < 0 ? 0 : nivel - d)); // para cima, mais esforço

  // o painel cabe entre o topo da conversa e a caixa de texto; se faltar altura, a lista de modelos é que rola
  const [altura, setAltura] = useState(ALTURA);
  useLayoutEffect(() => {
    const chat = caixa.current?.closest(".cv-chat"), comp = caixa.current?.closest(".cv-compositor");
    if (!aberto || !chat || !comp) return;
    const medir = () => setAltura(Math.min(ALTURA, comp.getBoundingClientRect().top - chat.getBoundingClientRect().top - 14));
    medir();
    const ro = new ResizeObserver(medir);
    ro.observe(chat);
    ro.observe(comp);
    return () => ro.disconnect();
  }, [aberto, caixa]);

  const atual = modelo?.lista.find((m) => m.valor === modelo.atual);
  const nada = !modelo && !niveis.length && !chaves.length && !listas.length;
  const visiveis = modelo?.lista.filter((m, i) => todos || i < A_VISTA || m.valor === modelo.atual) ?? [];
  const escondidos = (modelo?.lista.length ?? 0) - visiveis.length;
  // o agente já anunciou o que tem e não há o que escolher
  if (nada && !anunciado.deAntes) return null;
  return (
    <div className="cvm" ref={caixa}>
      <button ref={botao} className={`cvm-botao${aberto ? " aberto" : ""}`} onClick={() => setAberto(!aberto)} aria-expanded={aberto}
        title={`Modelo, esforço e opções do agente${niveis.length ? " (a roda do mouse muda o esforço)" : ""}`}>
        {chaves.filter((c) => c.atual === "on").map((c) => <Icone key={c.config} g={c} />)}
        <span className="cvm-nome">{atual ? (atual.valor === "default" ? atual.nota ?? atual.nome : atual.nome) : "Modelo"}</span>
        {nivel >= 0 && <span className="cvm-nivel">{niveis[nivel].nome}</span>}
        <ChevronDown size={12} />
      </button>
      {aberto && (
        <div className="cvm-painel" style={{ maxHeight: altura }}>
          {anunciado.deAntes && (
            <div className="cvm-nota">{nada ? "O modelo e as opções aparecem depois da primeira mensagem." : `O ${nomeDo(agente)} ainda não começou nesta conversa. Sem escolha sua, vale o padrão dele.`}</div>
          )}
          {modelo && (
            <>
              <div className="cvm-rotulo">Modelo</div>
              <div className="cvm-modelos">
                {visiveis.map((m) => (
                  <button key={m.valor} className={`cvm-modelo${m === atual ? " atual" : ""}`} title={m.nota} onClick={() => { if (m !== atual) mudar(modelo.config, m.valor); }}>
                    <b>{m.nome}</b><span>{m.nota}</span>{m === atual && <Check size={14} />}
                  </button>
                ))}
                {escondidos > 0 && <button className="cvm-modelo mais" onClick={() => setTodos(true)}><ChevronRight size={13} /> Mais {escondidos} {escondidos === 1 ? "modelo" : "modelos"}</button>}
              </div>
            </>
          )}
          {esforco && niveis.length > 0 && (
            <div className="cvm-secao">
              <div className="cvm-linha">
                <span className="cvm-rotulo">Esforço</span>
                <span className="cvm-valor">{nivel >= 0 ? niveis[nivel].nome : esforco.atual === "default" ? "Padrão do modelo" : ""}</span>
                {esforco.lista.length > niveis.length && <button className={`cvm-padrao${esforco.atual === "default" ? " atual" : ""}`} onClick={() => mudar(esforco.config, "default")}>Padrão</button>}
              </div>
              <Degraus niveis={niveis} i={nivel} ir={irAoNivel} />
            </div>
          )}
          {(chaves.length > 0 || listas.length > 0) && (
            <div className="cvm-secao cvm-extras">
              {chaves.map((c) => (
                <button key={c.config} className={`cvm-chave${c.atual === "on" ? " ligada" : ""}`} aria-pressed={c.atual === "on"} title={`${c.nome}: ${c.atual === "on" ? "ligado" : "desligado"}`}
                  onClick={() => mudar(c.config, c.atual === "on" ? "off" : "on")}>
                  <Icone g={c} /> {c.nome}
                </button>
              ))}
              {listas.map((l) => (
                <label key={l.config} className="cvm-lista">{l.nome}
                  <Seletor value={l.atual} aoMudar={(v) => mudar(l.config, v)}>
                    {!l.lista.some((v) => v.valor === l.atual) && <option value={l.atual} disabled>Escolher…</option>}
                    {l.lista.map((v) => <option key={v.valor} value={v.valor}>{v.nome}</option>)}
                  </Seletor>
                </label>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/** A barrinha em degraus: clicar, arrastar ou usar as setas. Sem nível escolhido (Padrão), fica apagada. */
function Degraus({ niveis, i, ir }: { niveis: Valor[]; i: number; ir: (k: number) => void }) {
  const trilho = useRef<HTMLDivElement>(null);
  const fim = Math.max(1, niveis.length - 1);
  const doMouse = (x: number) => { const r = trilho.current!.getBoundingClientRect(); ir(Math.round(((x - r.left) / r.width) * fim)); };
  return (
    <div className={`cvm-degraus${i < 0 ? " padrao" : ""}`} role="slider" tabIndex={0} aria-label="Esforço" aria-valuemin={0} aria-valuemax={fim}
      aria-valuenow={Math.max(0, i)} aria-valuetext={niveis[i]?.nome ?? "Padrão"}
      onPointerDown={(e) => { e.currentTarget.setPointerCapture(e.pointerId); doMouse(e.clientX); }}
      onPointerMove={(e) => { if (e.buttons & 1) doMouse(e.clientX); }}
      onKeyDown={(e) => {
        const d = e.key === "ArrowRight" || e.key === "ArrowUp" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowDown" ? -1 : 0;
        if (d) { e.preventDefault(); ir(i < 0 ? 0 : i + d); }
      }}>
      <div className="cvm-trilho" ref={trilho}>
        {i >= 0 && <div className="cvm-cheio" style={{ width: `${(i / fim) * 100}%` }} />}
        {niveis.map((n, k) => <i key={n.valor} title={n.nome} className={k === i ? "atual" : k < i ? "passou" : ""} style={{ left: `${(k / fim) * 100}%` }} />)}
      </div>
    </div>
  );
}
