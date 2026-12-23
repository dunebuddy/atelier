// Configurações → Orquestrador: regras e limites, modelos por provedor, cotas, texto de cada modelo e capacidades.
import { useEffect, useRef, useState } from "react";
import { ArrowLeft, BarChart3, Check, ChevronRight, Download, Layers, ListChecks, Loader2, Minus, Pencil, Undo2 } from "lucide-react";
import { BASE, type Preferencias } from "../../api";
import { avisar, falhou, quando } from "../../ui";
import { Interruptor } from "../Automacao";
import { AbasConfig, BlocoConfig, LinhaConfig } from "../config/Estrutura";
import { nomeDo, Selo } from "./agentes";
import { apiConversa, type SituacaoAgente } from "./Conversa";
import { CAPACIDADES, FAZ, PROVEDORES, type CapacidadeId, type ModeloOrq, type ProvedorId, type ProvedorOrq } from "./modelosOrquestrador";
import { QualidadeOrquestrador } from "./QualidadeOrquestrador";
import "./orquestrador.css";

type PrefsOrq = { escolhe: string; liberados: string[]; vetados: string[]; diretivas: Record<string, string>; ligado: boolean; juntas?: number; juntas_global?: number; guarda_comandos?: boolean; paralelizacao?: string };
const chaveDe = (p: ProvedorId, m: string) => `${p}/${m}`;
/** os que vêm marcados de fábrica no Mix & match */
const DE_FABRICA = PROVEDORES.flatMap((p) => p.modelos.filter((m) => !m.desligado).map((m) => chaveDe(p.id, m.id)));
const resumo = (t: string) => t.split(/\n\s*\n/)[0];

/** Quanto sobra de cada conta. `null`: o agente não está nesta máquina. */
interface CotaOrq { janelas: { nome: string; usado: number; volta?: string | null }[]; acabou?: boolean }
type Cotas = Partial<Record<ProvedorId, CotaOrq | null>>;

/** O bloco que a busca das Configurações leva à aba Qualidade e roteamento. */
export const ALVO_QUALIDADE = "Qualidade e roteamento";

/** O que quem abriu Configurações → Orquestrador pediu: a aba Qualidade e roteamento, ou direto a página de um modelo. */
export interface PedidoOrquestrador {
  aba?: "qualidade";
  modelo?: { provedor: string; modelo: string };
  vez: number;
}

export function SecaoOrquestrador({ prefs, mudar: mudarPrefs, pedido, aoAtenderPedido }: {
  prefs: Preferencias;
  mudar: (d: Partial<Preferencias>) => void;
  pedido?: PedidoOrquestrador | null;
  aoAtenderPedido?: () => void;
}) {
  const p: PrefsOrq = { ...prefs.orquestrador, liberados: prefs.orquestrador.liberados ?? DE_FABRICA };
  const [cotas, setCotas] = useState<Cotas | null>(null);
  const [situacao, setSituacao] = useState<SituacaoAgente[] | null>(null);
  const [preparando, setPreparando] = useState<string | null>(null);
  const [erroPreparo, setErroPreparo] = useState<Record<string, string>>({});
  const lerCotas = () => {
    fetch(`${BASE}/orquestrador/cotas`)
      .then(async (r) => (r.ok ? setCotas(await r.json()) : Promise.reject(new Error(`erro ${r.status}`))))
      .catch((e) => { setCotas({}); falhou(e); });
  };
  useEffect(() => {
    lerCotas();
    apiConversa.agentes().then(setSituacao).catch(() => setSituacao([]));
  }, []);
  const preparar = async (agenteId: string) => {
    setPreparando(agenteId);
    setErroPreparo((e) => { const { [agenteId]: _, ...resto } = e; return resto; });
    try {
      setSituacao(await apiConversa.preparar(agenteId));
      avisar(`${nomeDo(agenteId)} pronto para o orquestrador.`);
      lerCotas();
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      setErroPreparo((x) => ({ ...x, [agenteId]: msg }));
      falhou(e);
    } finally {
      setPreparando(null);
    }
  };
  const situacaoDe = (agente: string) => situacao?.find((x) => x.id === agente);
  const [aba, setAba] = useState<"modelos" | "capacidades" | "qualidade">(pedido?.aba ?? "modelos");
  const [aberto, setAberto] = useState<{ prov: ProvedorOrq; m: ModeloOrq } | null>(null);
  const topo = useRef<HTMLDivElement>(null);
  const rolou = useRef(0);
  const mudar = (d: Partial<PrefsOrq>) => mudarPrefs({ orquestrador: { ...prefs.orquestrador, ...d } });
  const mix = p.escolhe === "mix";
  const marcar = (ks: string[], sim: boolean) => mudar({ liberados: sim ? [...new Set([...p.liberados, ...ks])] : p.liberados.filter((x) => !ks.includes(x)) });
  const gravar = (k: string, texto: string, fabrica: string) => {
    const { [k]: _, ...resto } = p.diretivas;
    const t = texto.trim();
    mudar({ diretivas: !t || t === fabrica ? resto : { ...resto, [k]: t } });
  };
  // a página do modelo abre no começo; ao voltar, a lista fica onde estava
  const corpo = () => topo.current?.closest<HTMLElement>(".config-corpo");
  const abrir = (x: typeof aberto) => { if (x) rolou.current = corpo()?.scrollTop ?? 0; setAberto(x); };
  useEffect(() => { corpo()?.scrollTo({ top: aberto ? 0 : rolou.current }); }, [aberto]);
  // "Abrir cartela" numa sugestão da aba Qualidade: leva direto à página do modelo
  const abrirModelo = (provedor: string, modelo: string) => {
    const prov = PROVEDORES.find((x) => x.id === provedor);
    const m = prov?.modelos.find((x) => x.id === modelo || chaveDe(prov.id, x.id) === modelo);
    if (prov && m) abrir({ prov, m });
    else avisar("Esse modelo não está mais na cartela.");
  };
  // pedido de fora (a busca das Configurações, o "Abrir cartela" do Desempenho): vale uma vez só
  useEffect(() => {
    if (!pedido) return;
    if (pedido.aba) setAba(pedido.aba);
    if (pedido.modelo) { setAba("modelos"); abrirModelo(pedido.modelo.provedor, pedido.modelo.modelo); }
    aoAtenderPedido?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pedido]);

  if (aberto) {
    const k = chaveDe(aberto.prov.id, aberto.m.id);
    return (
      <div ref={topo} className="orq-wrap">
        <PaginaModelo
          key={k}
          {...aberto}
          texto={p.diretivas[k]}
          gravar={(t) => gravar(k, t, aberto.m.diretiva)}
          voltar={() => abrir(null)}
        />
      </div>
    );
  }
  const prontoDe = (x: ProvedorOrq) => {
    const s = situacaoDe(x.agente);
    return s ? s.pronto : cotas?.[x.id] !== null;
  };
  const usaveis = PROVEDORES.filter(prontoDe).flatMap((x) => x.modelos.map((m) => chaveDe(x.id, m.id)));
  const nenhum = mix && !usaveis.some((k) => p.liberados.includes(k));
  return (
    <div ref={topo} className="orq-wrap">
      <BlocoConfig
        titulo="Regras e limites"
        descricao="No modo Orquestrar, o agente divide o pedido em tarefas, escolhe o modelo adequado, confere o resultado e entrega tudo a você."
        alvo="Orquestrador pode escolher"
        semPreenchimento
      >
        <div className="orq-modos-bloco">
          <div className="orq-modos">
            <label className={`orq-modo${!mix ? " ligado" : ""}`}>
              <input type="radio" name="orq" checked={!mix} onChange={() => mudar({ escolhe: "provedor" })} />
              <div className="orq-modo-texto">
                <strong>Modelos do mesmo provedor <span className="dica-inline">(padrão)</span></strong>
                <small>Usa apenas modelos do provedor da conversa atual. Não precisa configurar nada.</small>
              </div>
            </label>
            <label className={`orq-modo${mix ? " ligado" : ""}`}>
              <input type="radio" name="orq" checked={mix} onChange={() => mudar({ escolhe: "mix" })} />
              <div className="orq-modo-texto">
                <strong>Mix &amp; match</strong>
                <small>Você escolhe modelos de qualquer provedor; o orquestrador equilibra custo e cotas entre contas.</small>
              </div>
            </label>
          </div>
          {nenhum && (
            <p className="orq-alerta" role="status">
              Marque pelo menos um modelo. Sem nenhum, vale o padrão: os do provedor da conversa.
            </p>
          )}
        </div>

        <LinhaConfig
          rotulo="Tarefas por orquestrador"
          descricao="De 1 a 10 por conversa. As outras aguardam na fila."
          alvo="Tarefas por orquestrador"
        >
          <input
            className="campo"
            type="number"
            min={1}
            max={10}
            step={1}
            style={{ width: 76 }}
            aria-label="Tarefas por orquestrador"
            key={p.juntas ?? 3}
            defaultValue={p.juntas ?? 3}
            onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }}
            onBlur={(e) => {
              const n = Math.min(10, Math.max(1, Math.round(Number(e.target.value) || 3)));
              e.target.value = String(n);
              if (n !== (p.juntas ?? 3)) mudar({ juntas: n });
            }}
          />
        </LinhaConfig>

        <LinhaConfig
          rotulo="Limite global no atelier"
          descricao="Máximo de tarefas despachadas rodando juntas em todo o atelier. As excedentes aguardam em fila compartilhada."
          alvo="Limite global no atelier"
        >
          <input
            className="campo"
            type="number"
            min={1}
            max={20}
            step={1}
            style={{ width: 76 }}
            aria-label="Limite global no atelier"
            key={p.juntas_global ?? 6}
            defaultValue={p.juntas_global ?? 6}
            onKeyDown={(e) => { if (e.key === "Enter") e.currentTarget.blur(); }}
            onBlur={(e) => {
              const valor = e.currentTarget.valueAsNumber;
              const n = Number.isNaN(valor) ? 6 : Math.min(20, Math.max(1, Math.round(valor)));
              e.target.value = String(n);
              if (n !== (p.juntas_global ?? 6)) mudar({ juntas_global: n });
            }}
          />
        </LinhaConfig>

        <LinhaConfig
          rotulo="Paralelização"
          descricao={
            (p.paralelizacao ?? "agressivo") === "normal"
              ? "Normal: paraleliza leituras, revisões e pastas já separadas; evita criar worktrees extras."
              : "Agressivo: abre worktrees git isolados para tarefas independentes no mesmo repo e enche as vagas simultâneas."
          }
          alvo="Paralelização"
        >
          <select
            className="campo"
            aria-label="Paralelização"
            value={(p.paralelizacao ?? "agressivo") === "normal" ? "normal" : "agressivo"}
            onChange={(e) => mudar({ paralelizacao: e.target.value })}
          >
            <option value="agressivo">Agressivo</option>
            <option value="normal">Normal</option>
          </select>
        </LinhaConfig>

        <LinhaConfig
          rotulo="Proteger orquestrador contra comandos demorados"
          descricao="Bloqueia apenas comandos que travam o turno por minutos (builds, testes longos, gh run watch, sleep longo), deixando git e leituras rápidas livres."
          alvo="Proteger orquestrador contra comandos demorados"
        >
          <Interruptor ligado={p.guarda_comandos ?? true} aoMudar={(v) => mudar({ guarda_comandos: v })} />
        </LinhaConfig>

        <LinhaConfig
          rotulo="Conversa nova"
          descricao="Começar novas conversas já no modo Orquestrar."
          alvo="Conversa nova"
        >
          <Interruptor ligado={p.ligado} aoMudar={(v) => mudar({ ligado: v })} />
        </LinhaConfig>
      </BlocoConfig>

      <AbasConfig
        ativa={aba}
        aoMudar={setAba}
        abas={[
          { id: "modelos", rotulo: "Modelos por provedor", icone: <Layers size={14} /> },
          { id: "capacidades", rotulo: "O que cada um consegue fazer", icone: <ListChecks size={14} /> },
          { id: "qualidade", rotulo: "Qualidade e roteamento", icone: <BarChart3 size={14} /> },
        ]}
      />

      {aba === "qualidade" ? (
        <QualidadeOrquestrador aoAbrirModelo={abrirModelo} />
      ) : aba === "modelos" ? (
        <div className="orq-provs">
          {PROVEDORES.map((prov) => {
            const s = situacaoDe(prov.agente);
            const fora = s ? !s.instalado : cotas?.[prov.id] === null;
            const ks = prov.modelos.map((m) => chaveDe(prov.id, m.id));
            const ligados = ks.filter((k) => p.liberados.includes(k)).length;
            const erro = erroPreparo[prov.agente];
            return (
              <section key={prov.id} className={`orq-prov${fora ? " fora" : ""}`}>
                <header>
                  {mix && (
                    <Caixa
                      ligada={!fora && ligados === ks.length}
                      meia={!fora && ligados > 0 && ligados < ks.length}
                      desligada={fora}
                      nome={`Todos da ${prov.nome}`}
                      mudar={(v) => marcar(ks, v)}
                    />
                  )}
                  <Selo agente={prov.agente} tamanho={18} />
                  <b>{prov.nome}</b>
                  {s && <EstadoAgente s={s} />}
                  {s?.preparavel && (
                    <button
                      type="button"
                      className="btn orq-preparar"
                      disabled={preparando != null}
                      onClick={() => preparar(prov.agente)}
                      title={s.desatualizado ? `Atualizar adaptador de ${s.versao ?? "sem versão"} para ${s.esperada}` : (s.falta ?? "Preparar adaptador")}
                    >
                      {preparando === prov.agente
                        ? <><Loader2 size={13} className="girando" /> Preparando…</>
                        : <><Download size={13} /> Preparar</>}
                    </button>
                  )}
                  <Cota c={cotas ? cotas[prov.id] : "lendo"} naoInstalado={s ? !s.instalado : undefined} />
                </header>
                {erro && <p className="orq-prov-aviso erro" role="alert">Não foi possível preparar: {erro}</p>}
                {!erro && s && s.instalado && !s.pronto && (
                  <p className="orq-prov-aviso" role="status">
                    {mix && ligados > 0
                      ? `Os modelos da ${prov.nome} estão liberados, mas não aparecem para o orquestrador enquanto o agente não estiver pronto: ${s.falta ?? "falta o adaptador."}`
                      : (s.falta ?? "O agente não está pronto neste computador.")}
                  </p>
                )}
                {!erro && s && s.pronto && s.desatualizado && (
                  <p className="orq-prov-aviso aviso-dica" role="status">
                    Adaptador desatualizado ({s.versao ?? "sem versão"}; esperado {s.esperada}). Clique em Preparar para atualizar.
                  </p>
                )}
                {prov.modelos.map((m) => {
                  const k = chaveDe(prov.id, m.id), minha = p.diretivas[k];
                  const solto = mix && !p.liberados.includes(k);
                  return (
                    <div key={k} className={`orq-modelo${solto ? " solto" : ""}`}>
                      {mix && <Caixa ligada={!fora && !solto} desligada={fora} nome={m.nome} mudar={(v) => marcar([k], v)} />}
                      <button type="button" onClick={() => abrir({ prov, m })} title={`Ver e mudar o texto do ${m.nome}`}>
                        <span className="orq-nome"><b>{m.nome}</b><Gasto n={m.gasto} /></span>
                        <span className="orq-resumo">{resumo(minha ?? m.diretiva)}</span>
                        {minha && <span className="tag cor-blue">editado</span>}
                        <ChevronRight size={15} />
                      </button>
                    </div>
                  );
                })}
              </section>
            );
          })}
        </div>
      ) : (
        <BlocoConfig
          titulo="O que cada provedor consegue fazer"
          descricao={
            mix
              ? "Antes de olhar o preço, o orquestrador descarta quem não faz a tarefa. Desmarque o que você não quer liberar para cada provedor."
              : "Antes de olhar o preço, o orquestrador descarta quem não faz a tarefa. No Mix & match você escolhe quem faz o quê."
          }
        >
          <Quadro cotas={cotas ?? {}} situacao={situacao} p={p} mix={mix} mudar={(vetados) => mudar({ vetados })} />
        </BlocoConfig>
      )}
    </div>
  );
}

/** O quadro de capacidades: uma linha por coisa a fazer, uma coluna por provedor. No Mix & match a marca se desliga. */
function Quadro({ cotas, situacao, p, mix, mudar }: { cotas: Cotas; situacao: SituacaoAgente[] | null; p: PrefsOrq; mix: boolean; mudar: (v: string[]) => void }) {
  const foraDe = (prov: ProvedorOrq) => {
    const s = situacao?.find((x) => x.id === prov.agente);
    return s ? !s.pronto : cotas[prov.id] === null;
  };
  const pode = (prov: ProvedorOrq, c: CapacidadeId) => !foraDe(prov) && !!FAZ[prov.id][c] && !p.vetados.includes(chaveDe(prov.id, c))
    && prov.modelos.some((m) => p.liberados.includes(chaveDe(prov.id, m.id)));
  return (
    <table className="orq-quadro">
      <thead><tr><th />{PROVEDORES.map((x) => <th key={x.id} className={foraDe(x) ? "fora" : ""}><span><Selo agente={x.agente} tamanho={15} /> {x.nome}</span></th>)}</tr></thead>
      <tbody>
        {CAPACIDADES.map((c) => (
          <tr key={c.id}>
            <th scope="row">{c.nome}{mix && !PROVEDORES.some((x) => pode(x, c.id)) && PROVEDORES.some((x) => FAZ[x.id][c.id]) && <small>ninguém liberado</small>}{PROVEDORES.every((x) => FAZ[x.id][c.id] === null) && <small className="nenhum">o agente sugere outro caminho</small>}</th>
            {PROVEDORES.map((x) => {
              const f = FAZ[x.id][c.id], k = chaveDe(x.id, c.id), fora = foraDe(x);
              const ligada = !p.vetados.includes(k);
              return (
                <td key={x.id} className={fora ? "fora" : ""}>
                  {f === undefined ? <span className="orq-nsei">a confirmar</span> : f === null ? <Minus size={14} className="orq-nao" aria-label="Não faz" /> : (
                    <label title={f.melhor ? "O melhor nesta tarefa, pelas comparações publicadas" : undefined}>
                      {mix ? <Caixa ligada={ligada && !fora} desligada={fora} nome={`${c.nome}: ${x.nome}`} mudar={(v) => mudar(v ? p.vetados.filter((y) => y !== k) : [...p.vetados, k])} /> : <Check size={14} className="orq-sim" aria-label="Faz" />}
                      <span className={mix && !ligada ? "solto" : ""}>{f.como}{f.melhor && <em>melhor</em>}</span>
                    </label>
                  )}
                </td>
              );
            })}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** A página de um modelo: o texto inteiro que o orquestrador lê, para ver com calma ou mudar. */
function PaginaModelo({ prov, m, texto, gravar, voltar }: { prov: ProvedorOrq; m: ModeloOrq; texto?: string; gravar: (t: string) => void; voltar: () => void }) {
  const [edicao, setEdicao] = useState<string | null>(null);
  const vale = texto ?? m.diretiva;
  return (
    <BlocoConfig className="orq-pagina">
      <button type="button" className="orq-voltar" onClick={voltar}><ArrowLeft size={14} /> Voltar ao Orquestrador</button>
      <div className="orq-pagina-cab">
        <Selo agente={prov.agente} tamanho={26} />
        <div><h3>{m.nome}</h3><span>{prov.nome} <Gasto n={m.gasto} com /></span></div>
      </div>
      {m.desligado && <p className="orq-alerta">{m.desligado}</p>}
      <div className="orq-pagina-barra">
        <h4>Quando usar este modelo{texto && <span className="tag cor-blue">editado por você</span>}</h4>
        {edicao == null && <>
          {texto && <button type="button" className="btn" onClick={() => gravar("")}><Undo2 size={13} /> Voltar ao original</button>}
          <button type="button" className="btn" onClick={() => setEdicao(vale)}><Pencil size={13} /> Editar</button>
        </>}
      </div>
      {edicao == null ? <Texto t={vale} /> : (
        <div className="orq-editor">
          <textarea autoFocus className="campo" value={edicao} aria-label={`Quando usar o ${m.nome}`} onChange={(e) => setEdicao(e.target.value)} onKeyDown={(e) => {
            if (e.key === "Escape") { e.stopPropagation(); e.nativeEvent.stopImmediatePropagation(); if (edicao === vale) setEdicao(null); }
            if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); gravar(edicao); setEdicao(null); }
          }} />
          <div>
            <button type="button" className="btn primario" onClick={() => { gravar(edicao); setEdicao(null); }}><Check size={13} /> Salvar</button>
            <button type="button" className="btn" onClick={() => setEdicao(null)}>Cancelar</button>
            <span className="dica-inline">O primeiro parágrafo é o resumo que aparece na lista.</span>
          </div>
        </div>
      )}
    </BlocoConfig>
  );
}

/** O texto com o pouco de formato que ele usa: parágrafos, linhas com "-" e títulos terminados em ":". */
function Texto({ t }: { t: string }) {
  return (
    <div className="orq-texto">
      {t.split(/\n\s*\n/).map((bloco, i) => {
        const linhas = bloco.split("\n");
        const titulo = linhas.length > 1 && /^[^-].*:$/.test(linhas[0].trim()) ? linhas.shift()!.trim().slice(0, -1) : null;
        const lista = linhas.every((l) => /^\s*-\s/.test(l));
        return (
          <div key={i}>
            {titulo && <b>{titulo}</b>}
            {lista ? <ul>{linhas.map((l, k) => <li key={k}>{l.replace(/^\s*-\s/, "")}</li>)}</ul> : <p>{linhas.join("\n")}</p>}
          </div>
        );
      })}
    </div>
  );
}

function EstadoAgente({ s }: { s: SituacaoAgente }) {
  if (!s.instalado) {
    return <span className="tag cor-gray" title={s.falta ?? undefined}>não instalado</span>;
  }
  if (!s.pronto) {
    return <span className="tag cor-orange" title={s.falta ?? undefined}>{s.adaptador ? "falta o adaptador" : "indisponível"}</span>;
  }
  if (s.desatualizado) {
    return <span className="tag cor-yellow" title={`Adaptador ${s.versao ?? "sem versão"}; o atual é ${s.esperada}`}>desatualizado</span>;
  }
  return <span className="tag cor-green">pronto</span>;
}

function Cota({ c, naoInstalado }: { c: CotaOrq | null | undefined | "lendo"; naoInstalado?: boolean }) {
  const ausente = naoInstalado ?? c === null;
  return (
    <span className="orq-cotas">
      {c === "lendo" ? "Vendo quanto resta da conta…" : ausente ? "Não instalado neste computador" : !c?.janelas.length ? (c?.acabou ? "A conta está sem cota agora" : "Uso da conta: não informado") : c.janelas.map((j) => {
        const resta = Math.max(0, 100 - j.usado);
        return (
          <span key={j.nome} className={`orq-cota${resta < 10 ? " fim" : resta < 30 ? " pouco" : ""}`} title={`${j.nome}: resta ${resta}%.${j.volta ? ` Renova ${quando(j.volta)}.` : ""}`}>
            {j.nome} <i><em style={{ width: `${resta}%` }} /></i> resta {resta}%
          </span>
        );
      })}
    </span>
  );
}

/** Quanto o modelo gasta da conta, de 1 a 4. */
function Gasto({ n, com }: { n: number; com?: boolean }) {
  const t = ["", "Gasta pouco", "Gasto médio", "Gasta bastante", "É o que mais gasta"][n];
  return <><span className="orq-gasto" role="img" aria-label={t} title={t}>{[1, 2, 3, 4].map((i) => <i key={i} className={i <= n ? "cheio" : ""} />)}</span>{com && t}</>;
}

function Caixa({ ligada, meia, desligada, nome, mudar }: { ligada: boolean; meia?: boolean; desligada?: boolean; nome: string; mudar: (v: boolean) => void }) {
  const r = useRef<HTMLInputElement>(null);
  useEffect(() => { if (r.current) r.current.indeterminate = !!meia; }, [meia]);
  return <input ref={r} type="checkbox" className="orq-caixa" checked={ligada} disabled={desligada} aria-label={nome} onChange={(e) => mudar(e.target.checked)} />;
}
