import { lazy, Suspense, useEffect, useState } from "react";
import { AppWindow, Bot, ChevronDown, FolderOpen, FolderTree, MessageSquare, SquareTerminal } from "lucide-react";
import { agentePadrao, nomeDo } from "./conversa/agentes";
import { abrirConversaDoWorkspace } from "./conversa/Conversa";
import { Popover, usePopover } from "./Popover";
import { api, BASE } from "../api";
import { abrir, avisar, falhou, Rota } from "../ui";
import { bate } from "../atalhos";

interface Programa {
  id: string;
  nome: string;
  comando: string;
  instalado: boolean;
}

// o xterm (e o CSS dele) só carrega quando o primeiro terminal abre
const TerminalXterm = lazy(() => import("./TerminalXterm").then((m) => ({ default: m.TerminalXterm })));

let proximaSessao = Date.now() % 1_000_000;
/** sessões abertas nesta execução do app; as outras voltaram do workspace guardado e estão paradas */
const vivas = new Set<number>();

/** Pasta do workspace ativo (a do item, ou a raiz da bancada): onde nasce o terminal que não disse onde. */
let pastaDoWorkspace: () => Promise<string | undefined> = async () => undefined;
export function definirPastaDoWorkspace(f: () => Promise<string | undefined>) {
  pastaDoWorkspace = f;
}

/** De quem é a pasta do workspace (para o menu dizer) e o item da janela em foco, quando não é o do workspace. */
export interface InfoWorkspace {
  /** "bancada MDB" ou "#d475363 Calculadora" */
  nome: string;
  /** o item aberto na janela em foco, se for outro que não o do workspace: oferece a pasta dele */
  outroItem?: { id: number; codigo?: string; titulo: string } | null;
  /** o documento do workspace (null = workspace da bancada): a conversa nova nasce nele */
  item?: number | null;
}
let infoWorkspace: () => InfoWorkspace = () => ({ nome: "workspace" });
export function definirInfoWorkspace(f: () => InfoWorkspace) {
  infoWorkspace = f;
}

/** Pasta do workspace ativo nas mãos de `f` (avisa se não tem). */
async function naPasta(f: (pasta: string) => void) {
  const p = await pastaDoWorkspace().catch(() => undefined);
  if (p) f(p);
  else avisar("Este workspace não tem pasta.");
}

/** Pasta de um item (criada na hora, se ainda não tem) nas mãos de `f`. */
async function naPastaDoItem(id: number, f: (pasta: string) => void) {
  try {
    f((await api.criarPasta(id)).pasta);
  } catch (e) {
    falhou(e);
  }
}

/** Agente com janela própria (Claude, Codex...) aberto fora do atelier, na pasta. Sem `pasta`, o app não aceita
 *  abrir numa pasta: o caminho vai para a área de transferência. */
interface AppExterno {
  id: string;
  nome: string;
  pasta: boolean;
}

async function abrirNoApp(app: AppExterno, pasta: string) {
  try {
    const r = await api.abrirPasta(pasta, `app:${app.id}`);
    if (!r.pasta) {
      await navigator.clipboard.writeText(pasta).catch(() => {});
      avisar(`O ${app.nome} não abre direto numa pasta: o caminho foi copiado, é só escolher a pasta lá.`);
    }
  } catch (e) {
    falhou(e);
  }
}

/** Abre um terminal (o shell, ou um agente) numa janela ao lado. */
export async function abrirTerminal(cwd?: string, programa?: string, titulo?: string, shell?: string, mcp?: string, login?: boolean) {
  abrir(await rotaTerminal(cwd, programa, titulo, shell, mcp, login), true);
}

/** A rota de um terminal novo (sessão nova); sem `cwd`, a pasta do workspace à vista. */
export async function rotaTerminal(cwd?: string, programa?: string, titulo?: string, shell?: string, mcp?: string, login?: boolean): Promise<Rota> {
  cwd ??= await pastaDoWorkspace().catch(() => undefined);
  const sessao = proximaSessao++;
  vivas.add(sessao);
  return { v: "terminal", sessao, cwd, programa, shell, mcp, login, titulo: titulo ?? nomePasta(cwd) ?? "terminal" };
}

/** Botão de terminal, como no VS Code: clique abre o shell padrão; a setinha escolhe o tipo (shells e agentes). */
export function BotaoTerminal() {
  const pop = usePopover();
  const [d, setD] = useState<{ shells: { id: string; nome: string }[]; agentes: Programa[] } | null>(null);
  const [apps, setApps] = useState<AppExterno[]>([]);
  useEffect(() => {
    if (!pop.ancora) return;
    fetch(`${BASE}/terminal/programas`).then((r) => r.json()).then(setD).catch(() => {});
    fetch(`${BASE}/apps`).then((r) => r.json()).then(setApps).catch(() => {});
  }, [pop.ancora]);
  const info = pop.ancora ? infoWorkspace() : { nome: "" };
  return (
    <span className="botao-terminal">
      <button className="btn-icone" title="Novo terminal (Ctrl+`)" onClick={() => abrirTerminal()}><SquareTerminal size={15} /></button>
      <button className="btn-icone seta" title="Outro terminal, um agente ou a pasta do workspace" onClick={pop.abrir}><ChevronDown size={12} /></button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={250}>
          <button className="menu-item" title={`Abre a conversa deste workspace (ou inicia uma com o ${nomeDo(agentePadrao())}, o agente padrão em Configurações → Conversa)`}
            onClick={() => { pop.fechar(); abrirConversaDoWorkspace(infoWorkspace().item ?? null, agentePadrao()); }}>
            <MessageSquare size={14} /> Chat
          </button>
          <div className="menu-rotulo">Terminal</div>
          {(d?.shells ?? []).map((s) => (
            <button key={s.id} className="menu-item" onClick={() => { abrirTerminal(undefined, undefined, s.nome, s.id); pop.fechar(); }}>
              <SquareTerminal size={14} /> {s.nome}
            </button>
          ))}
          <div className="menu-rotulo menu-rotulo-nome" title="O terminal e o explorador abrem na pasta do workspace em que você está">
            Pasta do workspace: {info.nome}
          </div>
          <button className="menu-item" onClick={() => { pop.fechar(); naPasta((p) => abrir({ v: "pastas", raiz: p }, true)); }}>
            <FolderTree size={14} /> Explorador em árvore
          </button>
          <button className="menu-item" onClick={() => { pop.fechar(); naPasta((p) => api.abrirPasta(p).catch(falhou)); }}>
            <FolderOpen size={14} /> No explorador do sistema
          </button>
          {apps.length > 0 && <div className="menu-rotulo" title="Agentes com janela própria: abrem fora do atelier, na pasta do workspace">Abrir com</div>}
          {apps.map((a) => (
            <button key={a.id} className="menu-item" title={a.pasta ? undefined : "Este app não abre direto numa pasta: o caminho vai copiado"}
              onClick={() => { pop.fechar(); naPasta((p) => abrirNoApp(a, p)); }}>
              <AppWindow size={14} /> {a.nome}
            </button>
          ))}
          {info.outroItem && (
            <>
              <div className="menu-rotulo menu-rotulo-nome" title="O documento aberto na janela em foco não é o deste workspace">
                Pasta deste item: {info.outroItem.codigo ? `#${info.outroItem.codigo} ` : ""}{info.outroItem.titulo}
              </div>
              <button className="menu-item" onClick={() => { pop.fechar(); naPastaDoItem(info.outroItem!.id, (p) => abrirTerminal(p)); }}>
                <SquareTerminal size={14} /> Terminal na pasta do item
              </button>
              <button className="menu-item" onClick={() => { pop.fechar(); naPastaDoItem(info.outroItem!.id, (p) => abrir({ v: "pastas", raiz: p }, true)); }}>
                <FolderTree size={14} /> Explorador em árvore
              </button>
              <button className="menu-item" onClick={() => { pop.fechar(); naPastaDoItem(info.outroItem!.id, (p) => api.abrirPasta(p).catch(falhou)); }}>
                <FolderOpen size={14} /> No explorador do sistema
              </button>
            </>
          )}
          <div className="menu-rotulo">Agentes</div>
          {(d?.agentes ?? []).map((a) => (
            <button key={a.id} className="menu-item" onClick={() => { abrirTerminal(undefined, a.id, a.nome); pop.fechar(); }}>
              <Bot size={14} /> {a.nome}
            </button>
          ))}
          {d && d.agentes.length === 0 && (
            <div className="menu-rotulo" style={{ textTransform: "none", letterSpacing: 0 }}>
              Nenhum agente ligado como Terminal. Ligue em Configurações → Integrações (precisa do MCP instalado).
            </div>
          )}
        </Popover>
      )}
    </span>
  );
}

/** Conteúdo de uma janela de terminal. A sessão vive enquanto a janela existir (trocar de aba ou de modo não mata). */
export function TerminalJanela({ sessao, cwd, programa, shell, mcp, login, visivel }: { sessao: number; cwd?: string; programa?: string; shell?: string; mcp?: string; login?: boolean; visivel: boolean }) {
  const [, setN] = useState(0);
  if (!vivas.has(sessao)) {
    return (
      <div className="janela-terminal parado">
        <div>
          <SquareTerminal size={22} />
          <p>Terminal parado: o app foi fechado{programa ? " (o agente também parou)" : ""}.</p>
          {cwd && <p className="dica-inline">{cwd}</p>}
          <button className="btn primario" onClick={() => { vivas.add(sessao); setN((n) => n + 1); }}>Reabrir {programa ? "o agente" : "o terminal"}</button>
        </div>
      </div>
    );
  }
  return (
    <div className="janela-terminal">
      <Suspense fallback={null}>
        <TerminalXterm aba={{ id: sessao, titulo: "", cwd, programa, shell, mcp, login }} visivel={visivel} aoSair={() => {}} />
      </Suspense>
    </div>
  );
}

/**
 * Escolha do agente (pedido "agente" vindo do menu de pasta ou do item) e o atalho Ctrl+`.
 * Cada escolha abre uma janela de terminal no painel de trabalho.
 */
export function EscolherAgente() {
  const [escolher, setEscolher] = useState<{ cwd?: string; titulo?: string; ancora?: HTMLElement } | null>(null);
  const [programas, setProgramas] = useState<Programa[]>([]);
  const [apps, setApps] = useState<AppExterno[]>([]);

  useEffect(() => {
    fetch(`${BASE}/terminal/programas`).then((r) => r.json()).then((d) => setProgramas(d.agentes)).catch(() => {});
    if (escolher) fetch(`${BASE}/apps`).then((r) => r.json()).then(setApps).catch(() => setApps([]));
  }, [escolher]);

  const rotulo = (programa: string, titulo?: string) => {
    const p = programas.find((x) => x.id === programa);
    return `${p?.nome ?? programa}${titulo ? ` · ${titulo}` : ""}`;
  };

  useEffect(() => {
    const f = (e: Event) => {
      const d = (e as CustomEvent<{ cwd?: string; programa?: string; titulo?: string; ancora?: HTMLElement; login?: boolean }>).detail;
      if (d.programa === "agente") setEscolher({ cwd: d.cwd, titulo: d.titulo, ancora: d.ancora });
      else abrirTerminal(d.cwd, d.programa, d.login ? d.titulo : (d.programa ? rotulo(d.programa, d.titulo) : d.titulo), undefined, undefined, d.login);
    };
    const tecla = (e: KeyboardEvent) => {
      if (bate("terminal", e)) {
        e.preventDefault();
        abrirTerminal();
      }
      // Ctrl+Shift+E: o explorador em árvore da pasta do workspace
      if (bate("explorador", e)) {
        e.preventDefault();
        naPasta((p) => abrir({ v: "pastas", raiz: p }, true));
      }
    };
    window.addEventListener("atelier:terminal", f);
    window.addEventListener("keydown", tecla);
    return () => { window.removeEventListener("atelier:terminal", f); window.removeEventListener("keydown", tecla); };
  }, [programas]); // eslint-disable-line react-hooks/exhaustive-deps

  if (!escolher) return null;
  // só os que estão instalados e ligados; o caminho do programa fica na dica (não espreme o nome)
  const prontos = programas.filter((p) => p.instalado);
  const fechar = () => setEscolher(null);
  const conteudo = (
    <>
      <div className="menu-rotulo menu-rotulo-nome">Abrir{escolher.titulo ? ` em ${escolher.titulo}` : ""}: no terminal do atelier</div>
      {prontos.map((p) => (
        <button key={p.id} className="menu-item" title={p.comando}
          onClick={() => { abrirTerminal(escolher.cwd, p.id, rotulo(p.id, escolher.titulo)); fechar(); }}>
          <Bot size={14} /> {p.nome}
        </button>
      ))}
      {prontos.length === 0 && (
        <div className="menu-rotulo" style={{ textTransform: "none", letterSpacing: 0 }}>
          Nenhum agente ligado como Terminal. Ligue em Configurações → Integrações (precisa do MCP do atelier).
        </div>
      )}
      <button className="menu-item" onClick={() => { abrirTerminal(escolher.cwd, undefined, escolher.titulo); fechar(); }}>
        <SquareTerminal size={14} /> Só o terminal
      </button>
      {apps.length > 0 && escolher.cwd && (
        <>
          <div className="menu-rotulo" title="Agentes com janela própria: abrem fora do atelier, na pasta">Abrir com (app de desktop)</div>
          {apps.map((a) => (
            <button key={a.id} className="menu-item" title={a.pasta ? undefined : "Este app não abre direto numa pasta: o caminho vai copiado"}
              onClick={() => { fechar(); abrirNoApp(a, escolher.cwd!); }}>
              <AppWindow size={14} /> {a.nome}
            </button>
          ))}
        </>
      )}
    </>
  );
  if (escolher.ancora?.isConnected) {
    return <Popover ancora={escolher.ancora} aoFechar={fechar} largura={260}>{conteudo}</Popover>;
  }
  return (
    <div className="modal-fundo topo" onMouseDown={(e) => e.target === e.currentTarget && fechar()}>
      <div className="popover" style={{ position: "relative", width: 300, margin: "0 auto" }}>
        {conteudo}
      </div>
    </div>
  );
}

function nomePasta(cwd?: string) {
  return cwd?.split(/[\\/]/).filter(Boolean).pop();
}
