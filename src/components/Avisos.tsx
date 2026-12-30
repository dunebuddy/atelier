// Pilha de toasts (no canto configurado), sininho com o histórico, Configurações → Notificações e os hooks dos agentes.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Bell, Bot, CircleAlert, Info, Sparkles, Trash2, X } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { CSSProperties } from "react";
import { api, type HookAgente } from "../api";
import { falhou, mostrar } from "../ui";
import { Popover, usePopover } from "./Popover";
import {
  apagarNotificacao, Assunto, ASSUNTOS, assuntosEscondidos, configuracao, esconderAssuntos, limparNotificacoes, marcarLida, marcarTodasLidas, mudarConfiguracao, Notificacao,
  notificacoes, notificar, Posicao, viraToast,
} from "../notificacoes";
import { EstadoAgente } from "../agentes";
import { irAoCanal } from "./chat/estado";
import { menuDe } from "../menuContexto";
import { Seletor } from "./Seletor";

/** O "desfazer" do toast que está na tela (o Ctrl+Z do app usa). */
let desfazerNaTela: (() => void) | null = null;
export function desfazerAgora(): boolean {
  if (!desfazerNaTela) return false;
  desfazerNaTela();
  return true;
}

function useNotificacoes() {
  const [, setN] = useState(0);
  useEffect(() => {
    const f = () => setN((n) => n + 1);
    window.addEventListener("atelier:notificacoes", f);
    return () => window.removeEventListener("atelier:notificacoes", f);
  }, []);
}

/** o ícone de cada assunto (o mesmo no filtro do sininho e em cada notificação) */
const ICONE_ASSUNTO: Record<Assunto, LucideIcon> = { app: Info, agente: Bot, atualizacao: Sparkles };

function Icone({ n }: { n: Notificacao }) {
  if (n.nivel === "erro") return <CircleAlert size={16} className="ca-icone" />;
  if (n.assunto === "agente") return <Bot size={16} className="ca-icone" />;
  if (n.assunto === "atualizacao") return <Sparkles size={16} className="ca-icone" />;
  return <Info size={16} className="ca-icone" />;
}

/** Quanto tempo o toast fica na tela. Todo toast conta e some sozinho (a notificação continua no sininho, com o
 *  Desfazer); o que tem "Desfazer" e o de erro ficam um pouco mais. */
function duracao(n: Notificacao): number {
  const cfg = configuracao();
  return (cfg.segundos + (n.desfazer ? 5 : 0) + (n.acao ? 8 : 0) + (n.nivel === "erro" ? 3 : 0)) * 1000;
}

/** Quantas camadas aparecem atrás do toast da frente (o resto da pilha fica escondido). */
const CAMADAS = 5;
/** A camada k (0 = a da frente): quanto sobe e quanto encolhe. Cada uma sobe menos que a anterior, como um horizonte. */
function camada(k: number) {
  let y = 0;
  for (let j = 0; j < k; j++) y += 9 * 0.72 ** j;
  return { "--y": y.toFixed(2), "--s": (1 - 0.03 * k).toFixed(3), "--o": (1 - 0.13 * k).toFixed(2) } as CSSProperties;
}

/** Os toasts, num canto só (o mesmo dos cartões de versão nova, que entram aqui por portal). */
export function PilhaDeAvisos() {
  useNotificacoes();
  const [toasts, setToasts] = useState<Notificacao[]>([]);
  const timers = useRef(new Map<number, number>());
  // a hora em que cada toast some (contando) e o que falta (parado, com o mouse em cima da pilha)
  const fim = useRef(new Map<number, number>());
  const resta = useRef(new Map<number, number>());
  const pausada = useRef(false);
  const c = configuracao();
  // empilhados (o que some primeiro na frente, os de trás só como camadas); mouse em cima abre em lista e para o tempo
  const [aberta, setAberta] = useState(false);
  const pilhaRef = useRef<HTMLDivElement>(null);
  const [alturaFrente, setAlturaFrente] = useState(0);
  useLayoutEffect(() => {
    const frente = pilhaRef.current?.lastElementChild as HTMLElement | null;
    setAlturaFrente(frente?.offsetHeight ?? 0);
  }, [toasts]);

  const fechar = (id: number) => {
    window.clearTimeout(timers.current.get(id));
    timers.current.delete(id);
    fim.current.delete(id);
    resta.current.delete(id);
    setToasts((l) => l.filter((x) => x.id !== id));
  };
  const correr = (id: number, ms: number) => {
    window.clearTimeout(timers.current.get(id));
    resta.current.delete(id);
    fim.current.set(id, Date.now() + ms);
    timers.current.set(id, window.setTimeout(() => fechar(id), ms));
  };
  // parar guarda o que falta; voltar continua de onde parou (não recomeça)
  const pausar = () => {
    pausada.current = true;
    timers.current.forEach((t) => window.clearTimeout(t));
    timers.current.clear();
    fim.current.forEach((f, id) => resta.current.set(id, Math.max(0, f - Date.now())));
    fim.current.clear();
  };
  const retomar = () => {
    pausada.current = false;
    [...resta.current].forEach(([id, ms]) => correr(id, ms));
  };
  // o tempo para por dois motivos: o mouse em cima da pilha, ou o app fora de vista (minimizado/escondido: o aviso
  // espera você voltar). Só sem foco (o atelier à vista, você em outra janela) o tempo corre: pedido do Paulo, 17/11.
  // Os dois juntos decidem; a barrinha para junto.
  const sobre = useRef(false);
  const fora = useRef(typeof document !== "undefined" && document.hidden);
  const [parada, setParada] = useState(fora.current);
  const decidir = () => {
    const deve = sobre.current || fora.current;
    if (deve && !pausada.current) pausar();
    else if (!deve && pausada.current) retomar();
    setParada(deve);
  };
  useEffect(() => {
    if (fora.current) pausada.current = true;
    const olhar = () => { fora.current = document.hidden; decidir(); };
    window.addEventListener("focus", olhar);
    window.addEventListener("blur", olhar);
    document.addEventListener("visibilitychange", olhar);
    return () => { window.removeEventListener("focus", olhar); window.removeEventListener("blur", olhar); document.removeEventListener("visibilitychange", olhar); };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps
  // a pilha esvaziou (fechou o último com o mouse em cima): ela sai da tela sem `mouseleave`, então solta aqui,
  // senão os próximos nasceriam abertos e parados
  useEffect(() => {
    if (toasts.length === 0 && sobre.current) { sobre.current = false; setAberta(false); decidir(); }
  }, [toasts.length]); // eslint-disable-line react-hooks/exhaustive-deps
  const falta = (n: Notificacao) => resta.current.get(n.id) ?? Math.max(0, (fim.current.get(n.id) ?? Date.now()) - Date.now());

  useEffect(() => {
    // avisar()/falhou() do app chegam como evento e viram notificação
    const aviso = (e: Event) => {
      const d = (e as CustomEvent<{ msg: string; desfazer?: () => Promise<unknown> | void; erro?: boolean }>).detail;
      notificar({ msg: d.msg, nivel: d.erro ? "erro" : "info", assunto: "app", desfazer: d.desfazer });
    };
    const nova = (e: Event) => {
      const n = (e as CustomEvent<Notificacao>).detail;
      if (!viraToast(n)) return;
      setToasts((l) => [...l.filter((x) => x.id !== n.id), n].slice(-10));
      if (pausada.current) resta.current.set(n.id, duracao(n));
      else correr(n.id, duracao(n));
    };
    const vista = (e: Event) => {
      const serve = (e as CustomEvent<(n: Notificacao) => boolean>).detail;
      setToasts((l) => { const fica = l.filter((x) => !serve(x)); return fica.length === l.length ? l : fica; });
    };
    window.addEventListener("atelier:aviso", aviso);
    window.addEventListener("atelier:notificacao", nova);
    window.addEventListener("atelier:notificacoes-vistas", vista);
    return () => { window.removeEventListener("atelier:aviso", aviso); window.removeEventListener("atelier:notificacao", nova); window.removeEventListener("atelier:notificacoes-vistas", vista); };
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // o "desfazer" vale enquanto o toast dele está na tela
  const comDesfazer = [...toasts].reverse().find((t) => t.desfazer);
  desfazerNaTela = comDesfazer ? () => { comDesfazer.desfazer?.(); marcarLida(comDesfazer.id); fechar(comDesfazer.id); } : null;

  // a ordem: o que some primeiro fica na frente (o último, perto do canto); os que somem depois vão para trás
  const ordem = [...toasts].sort((a, b) => falta(b) - falta(a) || a.id - b.id);

  const agir = (n: Notificacao) => {
    marcarLida(n.id);
    if (n.rota) mostrar(n.rota);
    if (n.canal) irAoCanal(n.canal.id, n.canal.mensagem);
    if (n.agente != null) irAoAgente(n.agente);
    if (n.pedidos) window.dispatchEvent(new Event("atelier:pedidos"));
    fechar(n.id);
  };

  return (
    <div id="pilha-avisos" className={`pilha-avisos ${c.posicao}`}>
      {toasts.length > 0 && (
      <div
        ref={pilhaRef}
        className={`pilha-toasts${aberta || toasts.length === 1 ? " aberta" : " junta"}${parada ? " parada" : ""}`}
        style={{ "--altura-frente": `${alturaFrente}px` } as CSSProperties}
        // mouse em cima (mexendo de verdade, não um toast que nasceu debaixo do cursor parado) abre a pilha e segura
        // todos; saiu, junta de novo e todos voltam a contar
        onPointerMove={() => { if (!sobre.current) { sobre.current = true; setAberta(true); decidir(); } }}
        onMouseLeave={() => { sobre.current = false; setAberta(false); decidir(); }}
      >
      {ordem.map((n, i) => {
        const k = ordem.length - 1 - i;
        return (
        <div
          key={n.id}
          className={`cartao-aviso toast${n.nivel === "erro" ? " erro" : ""}${k > 0 ? " atras" : ""}${k > CAMADAS ? " longe" : ""}`}
          style={camada(Math.min(k, CAMADAS))}
          role={n.nivel === "erro" ? "alert" : "status"}
          onClick={() => agir(n)}
          // botão direito em qualquer canto fecha (fica no sininho)
          onContextMenu={(e) => { e.preventDefault(); e.stopPropagation(); fechar(n.id); }}
          title={`${n.agente != null ? "Clique para ir até o agente" : n.rota || n.canal || n.pedidos ? "Clique para abrir" : "Clique para fechar"} · botão direito fecha`}
        >
          <div className="ca-cabeca">
            <Icone n={n} />
            <span className="ca-msg">{n.de ? <strong>{n.de}: </strong> : null}{n.msg}</span>
            <button className="btn-icone" title="Fechar (fica no sininho)" onClick={(e) => { e.stopPropagation(); fechar(n.id); }}><X size={14} /></button>
          </div>
          {/* a barrinha do tempo: diminui até o toast fechar; com o mouse em cima para onde está */}
          <div className="toast-tempo" style={{ animationDuration: `${duracao(n)}ms`, animationDelay: `-${duracao(n) - falta(n)}ms` }} />
          {(n.desfazer || n.acao) && (
            <div className="ca-acoes">
              {n.desfazer && (
                <button className="btn" onClick={(e) => { e.stopPropagation(); n.desfazer?.(); marcarLida(n.id); fechar(n.id); }}>Desfazer <kbd>Ctrl Z</kbd></button>
              )}
              {n.acao && (
                <button className="btn primario" onClick={(e) => { e.stopPropagation(); n.acao?.fazer(); marcarLida(n.id); fechar(n.id); }}>{n.acao.rotulo}</button>
              )}
            </div>
          )}
        </div>
        );
      })}
      </div>
      )}
    </div>
  );
}

function quando(t: number): string {
  const d = new Date(t);
  const hoje = new Date().toDateString() === d.toDateString();
  return hoje ? d.toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" }) : d.toLocaleString("pt-BR", { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });
}

/** Sininho da barra de título: quantas não lidas e o histórico (apagar, agir, limpar). */
export function Sino() {
  useNotificacoes();
  const pop = usePopover();
  const todas = notificacoes();
  const escondidos = assuntosEscondidos();
  const visivel = (n: Notificacao) => !escondidos.includes(n.assunto);
  const lista = todas.filter(visivel);
  const naoLidas = lista.filter((n) => !n.lida).length;
  const alternar = (a: Assunto) => esconderAssuntos(escondidos.includes(a) ? escondidos.filter((x) => x !== a) : [...escondidos, a]);
  // limpar tudo (mostrando ou não) ou um assunto só, num clique; sobrou alguma, a lista continua aberta
  const limpar = (a?: Assunto) => {
    const sobra = !!a && todas.some((n) => n.assunto !== a);
    limparNotificacoes(a ? (n) => n.assunto === a : undefined);
    if (!sobra) pop.fechar();
  };
  return (
    <>
      <button className="bt-btn sino" title={naoLidas ? `${naoLidas} notificações novas` : "Notificações"} onClick={(e) => { if (pop.ancora) marcarTodasLidas(); pop.abrir(e); }}>
        <Bell size={16} />
        {naoLidas > 0 && <span className="sino-conta">{naoLidas > 99 ? "99+" : naoLidas}</span>}
      </button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={() => { marcarTodasLidas(); pop.fechar(); }} largura={380}>
          <div className="menu-rotulo sino-topo">
            <span>Notificações</span>
            <span className="sino-filtro">
              <button className={escondidos.length === 0 ? "ativo" : ""} title={`Todas (${todas.length})`} onClick={() => esconderAssuntos([])}>
                <Bell size={14} />
                {todas.length > 0 && <span className="sino-filtro-conta">{todas.length}</span>}
              </button>
              {ASSUNTOS.map((a) => {
                const Ic = ICONE_ASSUNTO[a.id];
                const n = todas.filter((x) => x.assunto === a.id).length;
                const fora = escondidos.includes(a.id);
                return (
                  <button key={a.id} className={fora ? "" : "ativo"} title={`${a.nome} (${n}): clique para ${fora ? "mostrar" : "esconder"}`} onClick={() => alternar(a.id)}>
                    <Ic size={14} />
                    {n > 0 && <span className="sino-filtro-conta">{n}</span>}
                  </button>
                );
              })}
            </span>
          </div>
          {todas.length > 0 && (
            <div className="sino-limpar">
              <span>Limpar:</span>
              <button className="btn" onClick={() => limpar()}><Trash2 size={13} /> Tudo ({todas.length})</button>
              {ASSUNTOS.map((a) => {
                const n = todas.filter((x) => x.assunto === a.id).length;
                const Ic = ICONE_ASSUNTO[a.id];
                return n > 0 && <button key={a.id} className="btn" title={`Limpar só ${a.nome}`} onClick={() => limpar(a.id)}><Ic size={13} /> {a.nome} ({n})</button>;
              })}
            </div>
          )}
          <div className="sino-lista">
            {lista.length === 0 && <div className="sino-vazio">{todas.length ? "Nada com este filtro." : "Nada por aqui."}</div>}
            {lista.map((n) => {
              const temDestino = !!(n.rota || n.canal || n.agente != null || n.pedidos);
              const ir = () => {
                if (n.rota) mostrar(n.rota);
                if (n.canal) irAoCanal(n.canal.id, n.canal.mensagem);
                if (n.agente != null) irAoAgente(n.agente);
                if (n.pedidos) window.dispatchEvent(new Event("atelier:pedidos"));
                if (temDestino) { marcarLida(n.id); pop.fechar(); }
              };
              const desfazer = () => { n.desfazer?.(); apagarNotificacao(n.id); };
              return (
              <div key={n.id} className={`sino-item${n.lida ? "" : " nova"}${n.nivel === "erro" ? " erro" : ""}`}
                onContextMenu={menuDe(() => [
                  temDestino && { rotulo: "Abrir", ao: ir },
                  !!n.desfazer && { rotulo: "Desfazer", ao: desfazer },
                  { rotulo: "Apagar", icone: <Trash2 size={14} />, ao: () => apagarNotificacao(n.id) },
                ])}>
                <Icone n={n} />
                <div className="sino-texto" onClick={ir} style={temDestino ? { cursor: "pointer" } : undefined}>
                  <div>{n.de ? <strong>{n.de}: </strong> : null}{n.msg}</div>
                  <div className="sino-quando">{quando(n.quando)}</div>
                </div>
                {n.desfazer && <button className="btn" onClick={desfazer}>Desfazer</button>}
                <button className="btn-icone mini" title="Apagar" onClick={() => apagarNotificacao(n.id)}><Trash2 size={12} /></button>
              </div>
              );
            })}
          </div>
        </Popover>
      )}
    </>
  );
}

const POSICOES: { id: Posicao; nome: string }[] = [
  { id: "baixo-direita", nome: "Embaixo, à direita" },
  { id: "baixo-esquerda", nome: "Embaixo, à esquerda" },
  { id: "cima-direita", nome: "Em cima, à direita" },
  { id: "cima-esquerda", nome: "Em cima, à esquerda" },
];

/** Configurações → Notificações. */
export function SecaoNotificacoes() {
  useNotificacoes();
  const c = configuracao();
  return (
    <>
      <h3>Notificações</h3>
      <p className="dica">Todo aviso do app fica no sininho, lá em cima, até você apagar. Aqui você escolhe quais aparecem na tela, onde e por quanto tempo.</p>
      <div className="linha-config">
        <span>Onde aparecem</span>
        <Seletor className="campo" value={c.posicao} aoMudar={(v) => mudarConfiguracao({ posicao: v as Posicao })}>
          {POSICOES.map((p) => <option key={p.id} value={p.id}>{p.nome}</option>)}
        </Seletor>
      </div>
      <div className="linha-config">
        <span>Tempo na tela (sem ação)</span>
        <Seletor className="campo" value={c.segundos} aoMudar={(v) => mudarConfiguracao({ segundos: Number(v) })}>
          {[3, 5, 8, 12, 20].map((s) => <option key={s} value={s}>{s} segundos</option>)}
        </Seletor>
      </div>
      <label className="linha-config"><span>Não mostrar na tela, só guardar no sininho</span>
        <input type="checkbox" checked={c.soGuardar} onChange={(e) => mudarConfiguracao({ soGuardar: e.target.checked })} />
      </label>
      <div className="linha-config">
        <span>Mostrar na tela</span>
        <Seletor className="campo" value={c.nivel} aoMudar={(v) => mudarConfiguracao({ nivel: v as "erro" | "aviso" | "tudo" })}>
          <option value="tudo">Tudo</option>
          <option value="aviso">Erros e avisos</option>
          <option value="erro">Só erros</option>
        </Seletor>
      </div>
      <h4>Assuntos que aparecem na tela</h4>
      {([["app", "Avisos do app (salvo, copiado, desfazer)"], ["agente", "Agentes (terminou, esperando você, pedidos)"], ["atualizacao", "Versão nova e atualização"]] as const).map(([k, nome]) => (
        <label key={k} className="linha-config"><span>{nome}</span>
          <input type="checkbox" checked={c.assuntos[k]} onChange={(e) => mudarConfiguracao({ assuntos: { ...c.assuntos, [k]: e.target.checked } })} />
        </label>
      ))}
      <button className="btn" style={{ marginTop: 12 }} onClick={() => notificar({ msg: "Assim aparece uma notificação.", nivel: "info", assunto: "app" })}>Mostrar um exemplo</button>
    </>
  );
}

/** Configurações → Integrações: instalar os hooks que contam ao atelier quando o agente terminou ou espera você. */
export function SecaoHooks() {
  const [hooks, setHooks] = useState<HookAgente[] | null>(null);
  const [ocupado, setOcupado] = useState(false);
  const carregar = () => api.hooks().then(setHooks).catch(() => setHooks([]));
  useEffect(() => { carregar(); }, []);
  const mudar = async (h: HookAgente, remover: boolean) => {
    setOcupado(true);
    try {
      const r = remover ? await api.removerHook(h.id) : await api.instalarHook(h.id);
      const estado = remover ? "removidos" : h.desatualizado ? "atualizados" : "instalados";
      notificar({ msg: `${h.nome}: hooks ${estado} (${r.arquivo}). Vale para os agentes abertos daqui em diante.`, nivel: "info", assunto: "app" });
      await carregar();
    } catch (e) {
      falhou(e);
    } finally {
      setOcupado(false);
    }
  };
  return (
    <>
      <h4>Status dos agentes (hooks)</h4>
      <p className="dica">
        Com os hooks, o próprio agente avisa quando começou, quando está esperando você e quando terminou: a bancada
        dele ganha a carinha colorida e o sininho avisa. O hook é o <code>atelier-mcp</code> que já está instalado; ele só
        age em terminais do atelier e manda só o evento (nunca a conversa). O arquivo do agente ganha backup antes.
      </p>
      {hooks?.map((h) => (
        <div key={h.id} className="linha-config">
          <span>
            {h.nome} {h.desatualizado && <span className="tag cor-yellow">Desatualizado</span>}
            <span className="dica" style={{ display: "inline" }}>
              · {h.eventos}{h.aviso ? ` · ${h.aviso}` : ""}
              {h.desatualizado && h.motivo_desatualizado ? ` · ${h.motivo_desatualizado}` : ""}
            </span>
          </span>
          <div className="cfg-ag-con-acoes">
            {h.desatualizado && (
              <button className="btn primario" disabled={ocupado} onClick={() => mudar(h, false)}>Atualizar hooks</button>
            )}
            <button className={`btn${h.instalado ? "" : " primario"}`} disabled={ocupado} onClick={() => mudar(h, h.instalado)}>
              {h.instalado ? "Remover hooks" : h.aviso ? "Trocar pelo do atelier" : "Instalar hooks"}
            </button>
          </div>
        </div>
      ))}
    </>
  );
}

const CORES: Record<EstadoAgente | "sem", string> = {
  esperando: "esperando", trabalhando: "trabalhando", terminou: "terminou", parado: "parado", sem: "sem-agente",
};
const DICAS: Record<EstadoAgente | "sem", string> = {
  esperando: "Um agente está esperando você", trabalhando: "Agente trabalhando", terminou: "Um agente terminou",
  parado: "Agente parado", sem: "Sem agente",
};

/** A carinha do agente de uma bancada, na cor do status (esperando, trabalhando, terminou, parado, sem). */
export function CarinhaAgente({ estado, temAgente }: { estado: EstadoAgente | null; temAgente: boolean }) {
  const e = estado ?? (temAgente ? "parado" : "sem");
  return <span className={`carinha ${CORES[e]}`} title={DICAS[e]}><Bot size={13} /></span>;
}

/** Vai até o agente desta sessão (o App troca de bancada e foca o terminal dele). */
export function irAoAgente(sessao: number) {
  window.dispatchEvent(new CustomEvent("atelier:ir-agente", { detail: sessao }));
}

/** Para a API do agente avisar pela tela (o caso do `nao_consigo`). */
export function notificarFalta(texto: string, agente?: string) {
  notificar({ msg: `não sabe fazer isto pelo atelier: “${texto}”. Ficou anotado: clique para ver e mandar ao GitHub.`, nivel: "aviso", pedidos: true, assunto: "agente", de: agente ?? "Agente" });
}
