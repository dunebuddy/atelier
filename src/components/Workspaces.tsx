import { IndicadorDitado } from "./Ditado";
import { IndicadorRede } from "./IndicadorRede";
import { useEffect, useRef, useState } from "react";
import {
  Archive, ArchiveRestore, ChevronDown, ChevronRight, Cpu, GalleryHorizontalEnd, HardDrive, LayoutDashboard, LayoutPanelLeft, MemoryStick, PanelTop, Pencil, Power, RefreshCw, Search, Trash2, X,
} from "lucide-react";
import { janelaAtiva, rotaDe } from "../painel";
import type * as P from "../painel";
import { api, BASE } from "../api";
import { agentesDe as agentesDoPainel, casaBusca, GERAL, InfoWorkspace, itemDa, porUso, sessoesDe, workspaceDaSessao, Workspaces } from "../workspaces";
import { falhou, guardar, ler } from "../ui";
import { Popover, usePopover } from "./Popover";
import { Marca } from "./Marca";
import { CarinhaAgente } from "./Avisos";
import { Interruptor } from "./Automacao";
import { atender, estadoDe, filaDeEspera } from "../agentes";
import { ItemMenu, menuDe } from "../menuContexto";

/** Pede para abrir o workspace de um item (ou o "Geral", sem id). */
/** O ícone do workspace: o da bancada (fixo, nunca some) é a marca do atelier; o de um documento, o ícone dele. */
function IconeWs({ k, icone }: { k: string; icone?: string }) {
  if (k === GERAL) return <span className="ws-icone"><Marca tamanho={13} /></span>;
  return icone ? <span className="ws-icone">{icone}</span> : null;
}

/** O nome do workspace, que vira campo ao renomear (Enter grava, Esc desiste; vazio volta ao título do documento). */
function NomeWs({ info, editando, aoGravar, aoSair, classe, children }: {
  info: InfoWorkspace;
  editando: boolean;
  aoGravar: (nome: string) => void;
  aoSair: () => void;
  classe: string;
  children?: React.ReactNode;
}) {
  if (!editando) {
    const dica = info.nome && info.doc && info.nome !== info.doc ? `${info.titulo}\n(documento: ${info.doc})` : info.titulo;
    return <span className={classe} title={dica}>{children}{info.titulo}</span>;
  }
  return (
    <input
      autoFocus
      className="campo ws-renomear"
      defaultValue={info.nome ?? info.titulo}
      placeholder={info.doc ?? "Nome do workspace"}
      title="Enter grava · Esc desiste · vazio volta ao nome do documento"
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
      onFocus={(e) => e.target.select()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") { aoGravar(e.currentTarget.value); aoSair(); }
        if (e.key === "Escape") aoSair();
      }}
      onBlur={(e) => { aoGravar(e.target.value); aoSair(); }}
    />
  );
}

export function abrirWorkspace(item?: { id: number; titulo: string; icone?: string }) {
  window.dispatchEvent(new CustomEvent("atelier:workspace", { detail: item ?? null }));
}

/** Arquivar sozinho os workspaces parados (Configurações → Automação). Vale para todas as bancadas desta máquina. */
interface AutoArquivar { ativo: boolean; dias: number }
const lerAuto = (): AutoArquivar => {
  const v = ler<AutoArquivar | number>("workspaces.autoArquivar", { ativo: false, dias: 30 });
  return typeof v === "number" ? { ativo: v > 0, dias: v || 30 } : v;
};
/** Quantos dias parado até arquivar (0 = desligado). */
export const diasAutoArquivar = () => { const a = lerAuto(); return a.ativo ? a.dias : 0; };

export function DiasAutoArquivar() {
  const [a, setA] = useState(lerAuto);
  const mudar = (n: AutoArquivar) => { setA(n); guardar("workspaces.autoArquivar", n); window.dispatchEvent(new Event("atelier:auto-arquivar")); };
  return (
    <div className="auto-bloco">
      <div className="auto-cabeca">
        <Archive size={16} />
        <strong>Arquivar workspaces parados</strong>
        <Interruptor ligado={a.ativo} aoMudar={(v) => mudar({ ...a, ativo: v })} />
      </div>
      <p className="dica">
        Tira da lista de workspaces o que ficou fechado e sem ser aberto por muito tempo. As janelas ficam guardadas: ele
        vai para “Arquivados”, no fim da lista, e abrir de novo desarquiva. O da bancada e os abertos nunca são arquivados.
      </p>
      <div className={`auto-campos${a.ativo ? "" : " desligado"}`}>
        <label>Depois de <input type="number" min={1} value={a.dias} onChange={(e) => mudar({ ...a, dias: Math.max(1, Number(e.target.value) || 1) })} /> dias parado</label>
      </div>
    </div>
  );
}

const mb = (b: number) => (b >= 1024 ** 3 ? `${(b / 1024 ** 3).toFixed(1)} GB` : `${Math.round(b / 1024 ** 2)} MB`);

/** Na barra de título: o workspace atual; o menu troca, fecha (para os terminais) ou esquece. */
/** Apagar (esquecer) um workspace desligado: pede confirmação ali mesmo, na linha (Sim / Não). */
function ApagarWs({ aoApagar }: { aoApagar: () => void }) {
  const [confirmando, setConfirmando] = useState(false);
  if (!confirmando) {
    return (
      <button className="btn-icone mini" title="Apagar (some da lista; o workspace do documento volta vazio; o documento fica)"
        onClick={(e) => { e.stopPropagation(); setConfirmando(true); }}><Trash2 size={12} /></button>
    );
  }
  return (
    <span className="ws-confirma" onClick={(e) => e.stopPropagation()}>
      Apagar?
      <button className="btn mini ws-confirma-sim" autoFocus onClick={() => { setConfirmando(false); aoApagar(); }}>Sim</button>
      <button className="btn mini" onClick={() => setConfirmando(false)}>Não</button>
    </span>
  );
}

/** Botão direito num workspace (linha da lista ou cartão): os mesmos botões que ele mostra. */
function itensDoWorkspace({ k, aberto, atual, arquivado, abrir, renomear, desligar, arquivar, desarquivar, apagar }: {
  k: string; aberto: boolean; atual: boolean; arquivado: boolean;
  abrir: () => void; renomear?: () => void; desligar: () => void; arquivar: () => void; desarquivar: () => void; apagar: () => void;
}): (ItemMenu | false)[] {
  const guardado = !aberto && k !== GERAL;
  return [
    { rotulo: "Abrir", icone: <LayoutDashboard size={14} />, ao: abrir },
    !!renomear && { rotulo: "Renomear", icone: <Pencil size={14} />, ao: renomear },
    "sep",
    aberto && !(k === GERAL && atual) && { rotulo: "Desligar (para os terminais)", icone: <Power size={14} />, ao: desligar },
    guardado && !arquivado && { rotulo: "Arquivar", icone: <Archive size={14} />, ao: arquivar },
    guardado && arquivado && { rotulo: "Desarquivar", icone: <ArchiveRestore size={14} />, ao: desarquivar },
    guardado && { rotulo: "Apagar o workspace", icone: <Trash2 size={14} />, perigo: true, confirmar: "Apagar? O documento fica. Clique de novo", ao: apagar },
  ];
}

export function SeletorWorkspace({ ws, trocar, fechar, esquecer, renomear, arquivar, desarquivar }: {
  ws: Workspaces;
  trocar: (chave: string) => void;
  fechar: (chave: string) => void;
  esquecer: (chave: string) => void;
  renomear: (chave: string, nome: string) => void;
  arquivar: (chave: string) => void;
  desarquivar: (chave: string) => void;
}) {
  const pop = usePopover();
  const [editando, setEditando] = useState<string | null>(null);
  const [verArquivados, setVerArquivados] = useState(false);
  const info = ws.info[ws.ativo] ?? { titulo: "?" };
  // status dos agentes: redesenha quando um hook avisa
  const [, setN] = useState(0);
  useEffect(() => {
    const f = () => setN((n) => n + 1);
    window.addEventListener("atelier:agentes", f);
    return () => window.removeEventListener("atelier:agentes", f);
  }, []);
  const agentesDe = (k: string) => {
    const e = ws.estados[k];
    const ss = e ? agentesDoPainel(e) : [];
    return { estado: estadoDe(ss.map((s) => s.sessao)), temAgente: ss.some((s) => !!s.programa) };
  };
  // no botão: o mais importante entre todos os workspaces abertos
  const todos = ws.abertos.flatMap((k) => (ws.estados[k] ? agentesDoPainel(ws.estados[k]) : []));
  const geral = { estado: estadoDe(todos.map((s) => s.sessao)), temAgente: todos.some((s) => !!s.programa) };
  // o da bancada sempre em primeiro (ligado ou não; ele nunca é apagado nem arquivado); depois os ativos (abertos),
  // os fechados e, à parte, no fim, os arquivados
  // os ativos por nome; os fechados e os arquivados do usado por último para o mais antigo
  const porNome = (a: string, b: string) => (ws.info[a]?.titulo ?? "").localeCompare(ws.info[b]?.titulo ?? "");
  // busca pelo nome: a lupa abre a caixinha, ou é só começar a digitar com a lista aberta
  const [busca, setBusca] = useState<string | null>(null);
  const aberta = !!pop.ancora;
  useEffect(() => {
    if (!aberta) { setBusca(null); return; }
    if (busca != null) return;
    const f = (e: KeyboardEvent) => {
      const alvo = e.target as HTMLElement;
      if (e.key.length !== 1 || e.ctrlKey || e.altKey || e.metaKey || alvo.closest("input, textarea, [contenteditable]")) return;
      e.preventDefault();
      setBusca(e.key);
    };
    document.addEventListener("keydown", f);
    return () => document.removeEventListener("keydown", f);
  }, [aberta, busca]);
  const filtro = (k: string) => !busca || casaBusca(ws, k, busca);
  const todas = Object.keys(ws.estados).filter((k) => k !== GERAL);
  const arquivados = todas.filter((k) => ws.info[k]?.arquivado && filtro(k)).sort(porUso(ws));
  const chaves = [
    ...(ws.estados[GERAL] ? [GERAL] : []),
    ...todas.filter((k) => ws.abertos.includes(k) && !ws.info[k]?.arquivado).sort(porNome),
    ...todas.filter((k) => !ws.abertos.includes(k) && !ws.info[k]?.arquivado).sort(porUso(ws)),
  ].filter(filtro);
  const mostrarArquivados = verArquivados || (!!busca?.trim() && arquivados.length > 0);
  return (
    <>
      <button className="bt-btn seletor-ws" title="Workspace (Ctrl+Alt+PgUp / PgDn troca entre os abertos)" onClick={pop.abrir}>
        <LayoutDashboard size={14} />
        <span className="ws-nome" title={info.titulo}><IconeWs k={ws.ativo} icone={info.icone} />{info.titulo}</span>
        {(geral.temAgente || geral.estado) && <CarinhaAgente {...geral} />}
        {ws.abertos.length > 1 && <span className="ws-conta">{ws.abertos.length}</span>}
        <ChevronDown size={12} />
      </button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={480}>
          {busca == null ? (
            <div className="menu-rotulo ws-rotulo-busca">
              Workspaces
              <button className="btn-icone mini" title="Procurar pelo nome (ou comece a digitar)" onClick={() => setBusca("")}><Search size={12} /></button>
            </div>
          ) : (
            <div className="ws-busca">
              <Search size={13} />
              <input
                autoFocus
                className="campo"
                placeholder="Procurar workspace…"
                value={busca}
                onChange={(e) => setBusca(e.target.value)}
                onKeyDown={(e) => {
                  // Esc com texto limpa; vazio, fecha a caixinha (o Esc seguinte fecha a lista)
                  if (e.key === "Escape") { e.stopPropagation(); e.preventDefault(); setBusca(busca ? "" : null); }
                  if (e.key === "Enter") {
                    const k = chaves[0] ?? arquivados[0];
                    if (k) { trocar(k); pop.fechar(); }
                  }
                }}
              />
            </div>
          )}
          {chaves.length === 0 && arquivados.length === 0 && <div className="menu-item vazio">Nenhum workspace com esse nome.</div>}
          {chaves.map((k) => {
            const i = ws.info[k] ?? { titulo: k };
            const aberto = ws.abertos.includes(k);
            const janelas = ws.estados[k].metades.reduce((n, m) => n + m.janelas.length, 0);
            return (
              <div key={k} className={`menu-item ws-linha${k === ws.ativo ? " atual" : ""}`} onClick={() => { if (editando !== k) { trocar(k); pop.fechar(); } }}
                onContextMenu={menuDe(() => itensDoWorkspace({
                  k, aberto, atual: k === ws.ativo, arquivado: false,
                  abrir: () => { trocar(k); pop.fechar(); }, renomear: () => setEditando(k), desligar: () => fechar(k),
                  arquivar: () => arquivar(k), desarquivar: () => desarquivar(k), apagar: () => esquecer(k),
                }))}>
                <span className={`ws-ponto${aberto ? " vivo" : ""}`} title={aberto ? "Aberto (terminais rodando)" : "Fechado (as janelas voltam ao abrir)"} />
                <NomeWs info={i} editando={editando === k} aoGravar={(n) => renomear(k, n)} aoSair={() => setEditando(null)} classe="ws-titulo">
                  <IconeWs k={k} icone={i.icone} />
                </NomeWs>
                <button className="btn-icone mini ws-lapis" title="Renomear" onClick={(e) => { e.stopPropagation(); setEditando(k); }}><Pencil size={12} /></button>
                {aberto && <CarinhaAgente {...agentesDe(k)} />}
                <span className="dir" style={{ fontSize: 11 }}>{janelas} {janelas === 1 ? "janela" : "janelas"}</span>
                {/* ligado: só desligar (o atual vai para o da bancada; o da bancada, sendo o atual, não desliga).
                    desligado: arquivar ou apagar */}
                {aberto && !(k === GERAL && k === ws.ativo) && (
                  <button className="btn-icone mini" onClick={(e) => { e.stopPropagation(); fechar(k); }}
                    title={k === ws.ativo ? "Desligar (para os terminais; as janelas ficam guardadas) e ir para o workspace da bancada" : "Desligar (para os terminais; as janelas ficam guardadas)"}>
                    <Power size={12} />
                  </button>
                )}
                {!aberto && k !== GERAL && (
                  <button className="btn-icone mini" title="Arquivar (sai da lista; as janelas ficam guardadas)" onClick={(e) => { e.stopPropagation(); arquivar(k); }}><Archive size={12} /></button>
                )}
                {!aberto && k !== GERAL && <ApagarWs aoApagar={() => esquecer(k)} />}
              </div>
            );
          })}
          {arquivados.length > 0 && (
            <>
              <button className="menu-item ws-arquivados" onClick={() => setVerArquivados((v) => !v)}>
                {mostrarArquivados ? <ChevronDown size={13} /> : <ChevronRight size={13} />} Arquivados ({arquivados.length})
              </button>
              {mostrarArquivados && arquivados.map((k) => {
                const i = ws.info[k] ?? { titulo: k };
                return (
                  <div key={k} className="menu-item ws-linha arquivada" title="Clique para abrir (desarquiva)" onClick={() => { trocar(k); pop.fechar(); }}
                    onContextMenu={menuDe(() => itensDoWorkspace({
                      k, aberto: false, atual: false, arquivado: true,
                      abrir: () => { trocar(k); pop.fechar(); }, desligar: () => fechar(k),
                      arquivar: () => arquivar(k), desarquivar: () => desarquivar(k), apagar: () => esquecer(k),
                    }))}>
                    <span className="ws-ponto" />
                    <span className="ws-titulo"><IconeWs k={k} icone={i.icone} />{i.titulo}</span>
                    <span className="dir" style={{ fontSize: 11 }}>{i.arquivado ? `desde ${new Date(i.arquivado).toLocaleDateString("pt-BR")}` : ""}</span>
                    <button className="btn-icone mini" title="Desarquivar (volta para a lista, fechado)" onClick={(e) => { e.stopPropagation(); desarquivar(k); }}><ArchiveRestore size={12} /></button>
                    <ApagarWs aoApagar={() => esquecer(k)} />
                  </div>
                );
              })}
            </>
          )}
          <div className="menu-sep" />
          <button className="menu-item" onClick={() => { pop.fechar(); verWorkspaces(); }}>
            <LayoutDashboard size={14} /> Ver todos <span className="dir"><kbd>Ctrl Shift O</kbd></span>
          </button>
          <div className="menu-rotulo" style={{ textTransform: "none", letterSpacing: 0 }}>Todo documento tem o seu: na página do documento, “Workspace”.</div>
        </Popover>
      )}
    </>
  );
}

interface Medida {
  ram_maquina: number;
  /** o que a máquina ainda tem disponível (o resto é do atelier e dos outros programas) */
  ram_livre?: number;
  ram: number;
  cpu: number;
  nucleo: number;
  interface: number;
  sessoes: Record<string, { ram: number; cpu: number }>;
}

/** Barra de status: memória (principal) e CPU do atelier; o detalhe mostra quanto cada workspace gasta. */
/** Bytes como gente lê: 840 KB, 12 MB, 1,4 GB. */
const tamanho = (b: number) =>
  b >= 1024 ** 3 ? `${(b / 1024 ** 3).toLocaleString("pt-BR", { maximumFractionDigits: 1 })} GB`
  : b >= 1024 ** 2 ? `${Math.round(b / 1024 ** 2)} MB`
  : `${Math.max(1, Math.round(b / 1024))} KB`;

/** Quanto o workspace ocupa no disco: o do item (só ele e com os filhos) ou a bancada inteira. O núcleo guarda a
 *  medida por 5 minutos; aqui relê ao trocar de workspace e a cada 5 minutos. */
function IndicadorDisco({ ativo }: { ativo: string }) {
  const id = ativo === GERAL ? null : itemDa(ativo);
  const [item, setItem] = useState<{ proprio: number; com_filhos: number; filhos: number } | null>(null);
  const [bancada, setBancada] = useState<number | null>(null);
  const pop = usePopover();
  const [medindo, setMedindo] = useState(false);
  const medirRef = useRef<() => Promise<unknown>>(async () => {});
  // na hora: joga fora as medidas guardadas no núcleo antes de pedir
  const medirDeNovo = async () => {
    setMedindo(true);
    try { await api.esquecerTamanhos(); await medirRef.current(); } catch (e) { falhou(e); } finally { setMedindo(false); }
  };
  useEffect(() => {
    let vivo = true;
    const pedir = () => Promise.all([
      id != null ? api.tamanhoDoItem(id).then((r) => { if (vivo) setItem(r); }) : setItem(null),
      api.tamanhoDaBancada().then((r) => { if (vivo) setBancada(r.bytes); }),
    ]);
    medirRef.current = pedir;
    const medir = () => { pedir().catch(() => {}); };
    setItem(null);
    medir();
    // de 5 em 5 minutos, só com o app à vista (minimizado ou na bandeja não mede)
    const t = window.setInterval(() => { if (!document.hidden) medir(); }, 300000);
    return () => { vivo = false; window.clearInterval(t); };
  }, [id]);
  const principal = id != null ? (item ? tamanho(item.proprio) : "…") : bancada != null ? tamanho(bancada) : "…";
  return (
    <>
      <button className="bs-medida bs-disco" onClick={pop.abrir} title="Espaço em disco deste workspace (clique para ver com os filhos e a bancada inteira)">
        <HardDrive size={12} /> {principal}
        {id != null && item && item.filhos > 0 && <span className="rotulo-fraco">· {tamanho(item.com_filhos)} com os filhos</span>}
      </button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={300}>
          <div className="bs-disco-cab">
            <div className="menu-rotulo">Espaço em disco</div>
            <button className="btn-icone" onClick={medirDeNovo} disabled={medindo} title="Medir de novo agora"><RefreshCw size={13} className={medindo ? "girando" : undefined} /></button>
          </div>
          {id != null && (
            <div className="bs-grupo">
              <div className="bs-linha forte"><span>Só este documento</span><span>{item ? tamanho(item.proprio) : "calculando…"}</span></div>
              <div className="bs-linha forte">
                <span>Com os filhos{item ? ` (${item.filhos})` : ""}</span><span>{item ? tamanho(item.com_filhos) : "calculando…"}</span>
              </div>
            </div>
          )}
          <div className="bs-grupo">
            <div className="bs-linha forte"><span>A bancada inteira</span><span>{bancada != null ? tamanho(bancada) : "calculando…"}</span></div>
          </div>
          <div className="menu-rotulo" style={{ textTransform: "none", letterSpacing: 0 }}>
            Filhos são os itens que têm este como Pai, descendo a árvore. Para ver um filho, abra o workspace dele (ou
            pergunte ao agente da bancada). A medida é refeita a cada 5 minutos, ou na hora pelo botão acima.
          </div>
        </Popover>
      )}
    </>
  );
}

/** A fila dos agentes que esperam você (terminaram ou pedem ação), um por workspace, o mais antigo à esquerda. */
function FilaAgentes({ ws, irAoAgente }: { ws: Workspaces; irAoAgente: (sessao: number) => void }) {
  const [, setN] = useState(0);
  useEffect(() => {
    const f = () => setN((n) => n + 1);
    window.addEventListener("atelier:agentes", f);
    return () => window.removeEventListener("atelier:agentes", f);
  }, []);
  const todas = new Map<string, number[]>();
  const fila: { k: string; sessao: number; estado: "esperando" | "terminou" }[] = [];
  for (const f of filaDeEspera()) {
    const k = workspaceDaSessao(ws, f.sessao);
    // só os abertos: fechar ou arquivar o workspace para os terminais (o agente dele já não espera ninguém)
    if (!k || !ws.abertos.includes(k)) continue;
    const ja = todas.get(k);
    if (ja) { ja.push(f.sessao); continue; }
    todas.set(k, [f.sessao]);
    fila.push({ k, sessao: f.sessao, estado: f.estado as "esperando" | "terminou" });
  }
  if (!fila.length) return null;
  return (
    <span className="bs-fila">
      {fila.map((f) => {
        const titulo = ws.info[f.k]?.titulo ?? f.k;
        return (
          <button key={f.k} className={`bs-pilula ${f.estado}`} onClick={() => irAoAgente(f.sessao)}
            // botão direito: dispensa o alerta sem ir até lá (todos os agentes deste workspace na fila)
            onContextMenu={(e) => { e.preventDefault(); atender(todas.get(f.k) ?? [f.sessao]); }}
            title={`${titulo}: ${f.estado === "esperando" ? "um agente está esperando você" : "um agente terminou"} (clique para ir até ele; botão direito dispensa)`}>
            <CarinhaAgente estado={f.estado} temAgente />
            <span className="bs-pilula-nome">{titulo}</span>
          </button>
        );
      })}
    </span>
  );
}

export function BarraStatus({ ws, irAoAgente }: { ws: Workspaces; irAoAgente: (sessao: number) => void }) {
  const [m, setM] = useState<Medida | null>(null);
  const pop = usePopover();
  useEffect(() => {
    let vivo = true;
    const medir = () => fetch(`${BASE}/sistema`).then((r) => r.json()).then((d) => vivo && !d.erro && setM(d)).catch(() => {});
    medir();
    // app minimizado ou na bandeja: ninguém está olhando, não mede
    const t = window.setInterval(() => { if (!document.hidden) medir(); }, 3000);
    return () => { vivo = false; window.clearInterval(t); };
  }, []);
  const painelAtivo = ws.estados[ws.ativo];
  const janAtiva = painelAtivo ? janelaAtiva(painelAtivo) : undefined;
  const rotaAtiva = janAtiva ? rotaDe(janAtiva) : undefined;
  const itemWs = itemDa(ws.ativo);
  const handoffAlvo =
    rotaAtiva?.v === "conversa"
      ? { conversa_id: rotaAtiva.id, ...(itemWs != null ? { item_id: itemWs } : {}) }
      : rotaAtiva?.v === "item"
        ? { item_id: rotaAtiva.id }
        : itemWs != null
          ? { item_id: itemWs }
          : {};
  const botaoWs = (
    <button className="bs-ws" title="Workspaces: ver todos (Ctrl+Shift+O)" onClick={() => window.dispatchEvent(new Event("atelier:ver-workspaces"))}>
      <LayoutPanelLeft size={13} />
    </button>
  );
  if (!m) {
    return (
      <footer className="barra-status">
        {botaoWs}
        <FilaAgentes ws={ws} irAoAgente={irAoAgente} />
        <span style={{ flex: 1, minWidth: 8 }} />
        <IndicadorRede handoffAlvo={handoffAlvo} />
      </footer>
    );
  }

  const pct = Math.min(100, (m.ram / m.ram_maquina) * 100);
  // a máquina inteira: o nosso, o dos outros programas (Windows incluído) e o que sobra
  const livre = Math.min(m.ram_maquina, m.ram_livre ?? m.ram_maquina - m.ram);
  const outros = Math.max(0, m.ram_maquina - livre - m.ram);
  const pctOutros = Math.min(100 - pct, (outros / m.ram_maquina) * 100);
  const pctLivre = (livre / m.ram_maquina) * 100;
  const apertado = pctLivre < 15;
  const porWs = ws.abertos.map((k) => {
    const ss = sessoesDe(ws.estados[k]).map((s) => ({ ...s, ...(m.sessoes[String(s.sessao)] ?? { ram: 0, cpu: 0 }) }));
    return { k, info: ws.info[k] ?? { titulo: k }, ram: ss.reduce((n, s) => n + s.ram, 0), cpu: ss.reduce((n, s) => n + s.cpu, 0), ss };
  });
  const terminais = porWs.reduce((n, w) => n + w.ram, 0);
  const resto = Math.max(0, m.ram - terminais - m.interface - m.nucleo);

  return (
    <footer className="barra-status">
      {botaoWs}
      <FilaAgentes ws={ws} irAoAgente={irAoAgente} />
      <span style={{ flex: 1, minWidth: 8 }} />
      <IndicadorDitado interfaceRam={m.interface} />
      <IndicadorRede handoffAlvo={handoffAlvo} />
      <IndicadorDisco ativo={ws.ativo} />
      <button className="bs-medida" onClick={pop.abrir}
        title={`Memória da máquina (${mb(m.ram_maquina)}):\n· atelier: ${mb(m.ram)}\n· outros programas e o sistema: ${mb(outros)}\n· livre: ${mb(livre)}\nCPU do atelier ${m.cpu.toFixed(0)}% (clique para ver por workspace)`}>
        <MemoryStick size={12} />
        <span className={`bs-barra empilhada${apertado ? " apertada" : ""}`}>
          <span style={{ width: `${Math.max(2, pct)}%` }} className={pct > 25 ? "alto" : ""} />
          <span className="outros" style={{ width: `${pctOutros}%` }} />
        </span>
        {mb(m.ram)}
        <span className={`rotulo-fraco${apertado ? " bs-apertado" : ""}`}>· {mb(livre)} livre</span>
        <Cpu size={12} style={{ marginLeft: 8 }} />
        {m.cpu.toFixed(0)}%
      </button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={340}>
          <div className="menu-rotulo">Memória da máquina: {mb(m.ram_maquina)}</div>
          <div className="bs-grupo">
            <div className="bs-linha forte"><span><span className="bs-cor nosso" />atelier</span><span>{mb(m.ram)} ({pct.toFixed(1)}%)</span></div>
            <div className="bs-linha forte"><span><span className="bs-cor outros" />Outros programas e o sistema</span><span>{mb(outros)} ({pctOutros.toFixed(0)}%)</span></div>
            <div className={`bs-linha forte${apertado ? " bs-apertado" : ""}`}><span><span className="bs-cor" />Livre</span><span>{mb(livre)} ({pctLivre.toFixed(0)}%)</span></div>
          </div>
          <div className="menu-rotulo">Memória do atelier: {mb(m.ram)} · CPU {m.cpu.toFixed(0)}%</div>
          {porWs.map((w) => (
            <div key={w.k} className="bs-grupo">
              <div className="bs-linha forte">
                <span><IconeWs k={w.k} icone={w.info.icone} />{w.info.titulo}{w.k === ws.ativo ? " (atual)" : ""}</span>
                <span>{mb(w.ram)} · {w.cpu.toFixed(0)}%</span>
              </div>
              {w.ss.map((s) => (
                <div key={s.sessao} className="bs-linha"><span>{s.titulo}</span><span>{mb(s.ram)}</span></div>
              ))}
              {w.ss.length === 0 && <div className="bs-linha"><span className="vazio">sem terminais nem agentes</span><span /></div>}
            </div>
          ))}
          <div className="bs-grupo">
            <div className="bs-linha forte"><span>Interface (todas as janelas)</span><span>{mb(m.interface)}</span></div>
            <div className="bs-linha forte"><span>Núcleo (banco, API, MCP)</span><span>{mb(m.nucleo + resto)}</span></div>
          </div>
          <div className="menu-rotulo" style={{ textTransform: "none", letterSpacing: 0 }}>
            Terminais e agentes são contados por workspace. A interface é uma só para todos. Fechar um workspace (no seletor lá em cima) para os terminais dele.
          </div>
        </Popover>
      )}
    </footer>
  );
}


/** Abre a visão geral dos workspaces (Ctrl+Shift+O). */
export function verWorkspaces() {
  window.dispatchEvent(new Event("atelier:ver-workspaces"));
}

const ICONE_MODO: Record<string, React.ReactNode> = {
  abas: <PanelTop size={12} />,
  tile: <LayoutPanelLeft size={12} />,
  fita: <GalleryHorizontalEnd size={12} />,
};

/**
 * Visão geral (como o overview do Niri ou do Hyprland): um cartão por workspace, com o item dele, memória e CPU dos
 * terminais e agentes, e um esboço das janelas abertas. Setas escolhem, Enter vai, Esc fecha; digitar filtra.
 */
export function VisaoGeralWorkspaces({ ws, aoEscolher, aoFechar, fecharWs, renomear, arquivar, desarquivar, esquecer }: {
  ws: Workspaces;
  aoEscolher: (chave: string) => void;
  aoFechar: () => void;
  fecharWs: (chave: string) => void;
  renomear: (chave: string, nome: string) => void;
  arquivar: (chave: string) => void;
  desarquivar: (chave: string) => void;
  esquecer: (chave: string) => void;
}) {
  const [editando, setEditando] = useState<string | null>(null);
  const [m, setM] = useState<Medida | null>(null);
  const [busca, setBusca] = useState("");
  // status dos agentes (a carinha ao lado do título): redesenha quando um hook avisa
  const [, setNAg] = useState(0);
  useEffect(() => {
    const f = () => setNAg((n) => n + 1);
    window.addEventListener("atelier:agentes", f);
    return () => window.removeEventListener("atelier:agentes", f);
  }, []);
  // o da bancada sempre em primeiro (ligado ou não), depois os abertos, depois os guardados; os arquivados não entram
  const ordem = [
    GERAL,
    ...ws.abertos.filter((k) => k !== GERAL),
    ...Object.keys(ws.estados).filter((k) => k !== GERAL && !ws.abertos.includes(k)).sort(porUso(ws)),
  ].filter((k) => ws.estados[k] && !ws.info[k]?.arquivado && casaBusca(ws, k, busca));
  // os arquivados, à parte: só com "Mostrar arquivados", embaixo, depois de um traço
  const [verArquivados, setVerArquivados] = useState(() => ler("workspaces.geral.arquivados", false));
  const todosArquivados = Object.keys(ws.estados).filter((k) => ws.info[k]?.arquivado);
  const arquivados = todosArquivados
    .filter((k) => casaBusca(ws, k, busca))
    .sort(porUso(ws));
  // o que as setas percorrem: os ativos e, se à vista, os arquivados
  const nav = verArquivados ? [...ordem, ...arquivados] : ordem;
  const [sel, setSel] = useState(() => Math.max(0, ordem.indexOf(ws.ativo)));
  const grade = useRef<HTMLDivElement>(null);
  // a tela nasce com o atual selecionado, mesmo com o mouse parado em cima de outro cartão: o mouse só passa a
  // escolher depois de andar de verdade (uns pixels), para dar para começar pelo teclado
  const mouse = useRef<{ livre: boolean; x?: number; y?: number }>({ livre: false });
  const mexeu = (e: React.MouseEvent) => {
    const r = mouse.current;
    if (r.livre) return true;
    if (r.x == null) { r.x = e.clientX; r.y = e.clientY; return false; }
    r.livre = Math.abs(e.clientX - r.x) + Math.abs(e.clientY - (r.y ?? 0)) > 6;
    return r.livre;
  };

  useEffect(() => {
    let vivo = true;
    const medir = () => fetch(`${BASE}/sistema`).then((r) => r.json()).then((d) => vivo && !d.erro && setM(d)).catch(() => {});
    medir();
    // app minimizado ou na bandeja: ninguém está olhando, não mede
    const t = window.setInterval(() => { if (!document.hidden) medir(); }, 2000);
    return () => { vivo = false; window.clearInterval(t); };
  }, []);
  useEffect(() => setSel((s) => Math.min(s, Math.max(0, nav.length - 1))), [nav.length]);
  useEffect(() => { grade.current?.querySelector(".ws-cartao.sel")?.scrollIntoView({ block: "nearest" }); }, [sel]);

  const colunas = () => {
    const el = grade.current?.firstElementChild as HTMLElement | null;
    return el && grade.current ? Math.max(1, Math.round(grade.current.clientWidth / (el.offsetWidth + 14))) : 3;
  };
  const tecla = (e: React.KeyboardEvent) => {
    if (editando) return;
    // Enter num botão (o "Sim" do apagar) é do botão, não abre o workspace
    if ((e.key === "Enter" || e.key === " ") && (e.target as HTMLElement).closest("button")) return;
    const n = nav.length;
    if (e.key === "Escape") { e.preventDefault(); aoFechar(); }
    if (!n) return;
    if (e.key === "ArrowRight") { e.preventDefault(); setSel((s) => (s + 1) % n); }
    if (e.key === "ArrowLeft") { e.preventDefault(); setSel((s) => (s - 1 + n) % n); }
    if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => Math.min(n - 1, s + colunas())); }
    if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => Math.max(0, s - colunas())); }
    if (e.key === "Enter") { e.preventDefault(); aoEscolher(nav[sel]); }
  };

  return (
    <div className="ws-geral" onMouseDown={(e) => e.target === e.currentTarget && aoFechar()} onMouseMove={mexeu} onKeyDown={tecla}>
      <div className="ws-geral-topo">
        <LayoutDashboard size={18} />
        <strong>Workspaces</strong>
        <input autoFocus className="campo" placeholder="Procurar workspace pelo nome…" value={busca} onChange={(e) => { setBusca(e.target.value); setSel(0); }} />
        {m && <span className="dica-inline">atelier: {mb(m.ram)} · CPU {m.cpu.toFixed(0)}%</span>}
        <span style={{ flex: 1 }} />
        {todosArquivados.length > 0 && (
          <button className={`btn${verArquivados ? " ativo" : ""}`} title="Mostra os arquivados embaixo, separados"
            onClick={() => { const v = !verArquivados; setVerArquivados(v); guardar("workspaces.geral.arquivados", v); }}>
            <Archive size={13} /> {verArquivados ? "Esconder" : "Mostrar"} arquivados ({todosArquivados.length})
          </button>
        )}
        <span className="dica-inline">← → ↑ ↓ escolhe · Enter vai · Esc fecha</span>
        <button className="btn-icone" title="Fechar (Esc)" onClick={aoFechar}><X size={16} /></button>
      </div>
      <div className="ws-grade" ref={grade}>
        {ordem.map((k, i) => cartao(k, i))}
        {ordem.length === 0 && <div className="vazio-grande">Nenhum workspace com esse nome.</div>}
        {verArquivados && todosArquivados.length > 0 && (
          <>
            <div className="ws-geral-traco"><span>Arquivados ({arquivados.length})</span></div>
            {arquivados.map((k, i) => cartao(k, ordem.length + i))}
            {arquivados.length === 0 && <div className="vazio-grande">Nenhum arquivado com esse nome.</div>}
          </>
        )}
      </div>
    </div>
  );

  function cartao(k: string, i: number) {
          const info = ws.info[k] ?? { titulo: k };
          const e = ws.estados[k];
          const aberto = ws.abertos.includes(k);
          const ss = sessoesDe(e);
          const ram = ss.reduce((n, s) => n + (m?.sessoes[String(s.sessao)]?.ram ?? 0), 0);
          const cpu = ss.reduce((n, s) => n + (m?.sessoes[String(s.sessao)]?.cpu ?? 0), 0);
          const janelas = e.metades.reduce((n, x) => n + x.janelas.length, 0);
          // o mesmo sinal da lista da barra de título: trabalhando, esperando você, terminou, parado
          const ag = agentesDoPainel(e);
          const agente = { estado: estadoDe(ag.map((s) => s.sessao)), temAgente: ag.some((s) => !!s.programa) };
          return (
            <div
              key={k}
              className={`ws-cartao${i === sel ? " sel" : ""}${k === ws.ativo ? " atual" : ""}${aberto ? "" : " guardado"}${info.arquivado ? " arquivado" : ""}`}
              onMouseMove={(ev) => { if (mexeu(ev) && sel !== i) setSel(i); }}
              onClick={() => editando !== k && aoEscolher(k)}
              onContextMenu={menuDe(() => itensDoWorkspace({
                k, aberto, atual: k === ws.ativo, arquivado: !!info.arquivado,
                abrir: () => aoEscolher(k), renomear: () => setEditando(k), desligar: () => fecharWs(k),
                arquivar: () => arquivar(k), desarquivar: () => desarquivar(k), apagar: () => esquecer(k),
              }))}
            >
              <div className="ws-cartao-cabeca">
                <span className="ws-cartao-icone">{k === GERAL ? <Marca tamanho={18} /> : info.icone ?? "📄"}</span>
                {aberto && (agente.temAgente || agente.estado) && <CarinhaAgente {...agente} />}
                <NomeWs info={info} editando={editando === k} aoGravar={(n) => renomear(k, n)} aoSair={() => setEditando(null)} classe="ws-cartao-titulo" />
                {k === ws.ativo && <span className="ws-selo-atual">atual</span>}
                <button className="btn-icone mini ws-lapis" title="Renomear" onClick={(ev) => { ev.stopPropagation(); setEditando(k); }}><Pencil size={12} /></button>
                {aberto && !(k === GERAL && k === ws.ativo) && (
                  <button className="btn-icone mini" onClick={(ev) => { ev.stopPropagation(); fecharWs(k); }}
                    title={k === ws.ativo ? "Desligar (para os terminais; as janelas ficam guardadas) e ir para o workspace da bancada" : "Desligar (para os terminais; as janelas ficam guardadas)"}>
                    <Power size={12} />
                  </button>
                )}
                {/* desligado (e não o da bancada): arquivar (ou desarquivar) e apagar, como na lista da barra de título */}
                {!aberto && k !== GERAL && (info.arquivado ? (
                  <button className="btn-icone mini ws-some" title="Desarquivar (volta para a lista, sem abrir)"
                    onClick={(ev) => { ev.stopPropagation(); desarquivar(k); }}><ArchiveRestore size={12} /></button>
                ) : (
                  <button className="btn-icone mini ws-some" title="Arquivar (sai da lista; as janelas ficam guardadas)"
                    onClick={(ev) => { ev.stopPropagation(); arquivar(k); }}><Archive size={12} /></button>
                ))}
                {!aberto && k !== GERAL && <span className="ws-some"><ApagarWs aoApagar={() => esquecer(k)} /></span>}
              </div>
              {/* esboço das metades e das janelas */}
              <div className="ws-esboco">
                {(() => {
                  // um grupo (painel) do workspace, com as janelas dele
                  const grupo = (mt: (typeof e.metades)[number], mi: number) => (
                  <div key={mi} className={`ws-metade${mt.escondida ? " escondida" : ""}`}>
                    <div className="ws-modo">{ICONE_MODO[mt.modo]}</div>
                    {mt.janelas.map((j) => {
                      const r = rotaDe(j);
                      const s = r.v === "terminal" ? m?.sessoes[String(r.sessao)] : undefined;
                      return (
                        <div key={j.id} className={`ws-janela${j.id === mt.ativa ? " ativa" : ""}`}>
                          <span className="ws-janela-icone">{r.v === "terminal" ? (r.programa ? "🤖" : "›_") : r.v === "arquivos" ? "📁" : r.v === "pastas" ? "🗂️" : r.v === "site" ? "🌐" : r.v === "conversa" || r.v === "chat" ? "💬" : r.v === "dados" ? "🧾" : j.icone ?? "·"}</span>
                          <span className="ws-janela-titulo">{j.titulo ?? "…"}</span>
                          {s && <span className="ws-janela-ram">{mb(s.ram)}</span>}
                        </div>
                      );
                    })}
                    {mt.janelas.length === 0 && <div className="ws-janela vazia">vazio</div>}
                  </div>
                  );
                  // o arranjo: colunas lado a lado e linhas uma embaixo da outra, aninhadas como no painel
                  const no = (n: P.No, k: string | number): React.ReactNode => {
                    if ("g" in n) { const mi = e.metades.findIndex((x) => x.id === n.g); return mi >= 0 ? grupo(e.metades[mi], mi) : null; }
                    return (
                      <div key={k} className={`ws-divisao ${n.d}`}>
                        {n.f.map((f, i) => <div key={i} className="ws-fatia" style={{ flex: n.t[i] }}>{no(f, i)}</div>)}
                      </div>
                    );
                  };
                  return e.arranjo ? no(e.arranjo, "raiz") : e.metades.map(grupo);
                })()}
              </div>
              <div className={`ws-cartao-pe${aberto ? " vivo" : ""}`}>
                <span>{aberto ? (k === ws.ativo ? "atual" : "aberto") : info.arquivado ? `arquivado em ${new Date(info.arquivado).toLocaleDateString("pt-BR")}` : "guardado"}</span>
                <span>· {janelas} {janelas === 1 ? "janela" : "janelas"}</span>
                {ss.length > 0 && <span>· {ss.length} {ss.length === 1 ? "terminal" : "terminais"}</span>}
                <span style={{ flex: 1 }} />
                {aberto && ss.length > 0 && (
                  <span className="ws-uso"><MemoryStick size={11} /> {mb(ram)} <Cpu size={11} /> {cpu.toFixed(0)}%</span>
                )}
              </div>
            </div>
          );
  }
}
