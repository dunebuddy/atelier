import { useEffect, useRef, useState } from "react";
import { Mic, RotateCcw, Sparkles, Square, X } from "lucide-react";
import { AgenteCli, api, Workspaces, Preferencias, Visao } from "../api";
import { bate, combinacao } from "../atalhos";
import * as P from "../painel";
import { janelaAtiva, rotaDe } from "../painel";
import { avisar, guardar, ler, Rota } from "../ui";
import { BotaoDitado, useCampoDitado } from "./Ditado";
import * as W from "../bancadas";
import { Seletor } from "./Seletor";

/** Pedido que chega para a tela pelo websocket (do MCP ou do Comando). Veja ACOES_TELA em core/src/api.rs. */
export interface PedidoTela {
  acao: string;
  rota?: Rota;
  ao_lado?: boolean;
  metade?: number;
  texto?: string;
  codigo?: string;
  item?: { id: number; titulo: string };
  modo?: string;
  janela?: string;
  cwd?: string | null;
  programa?: string | null;
  shell?: string | null;
  titulo?: string | null;
  mostrar?: boolean;
  tema?: string;
  zoom?: number;
  secao?: string;
  preferencias?: Preferencias;
  /** o workspace a que o pedido se destina (cada janela só faz os da sua). O núcleo manda no campo `bancada` (nome do
   *  fio da v0.7.5, congelado); `workspace` é aceito também. */
  bancada?: string;
  workspace?: string;
  /** pedir_workspace: para onde o agente quer trocar */
  caminho?: string;
  nome?: string;
  /** agente: a sessão do terminal e o estado que o hook mandou; falta: quem pediu. Nos pedidos de tela, o terminal
   *  do agente que pediu: a tela faz na bancada dele, não no que está à vista */
  sessao?: number;
  estado?: string;
  agente?: string;
  /** rede: eventos do Warp (acao === "rede") */
  evento?: string;
  motivo?: string;
  p1_em_dia?: boolean;
  conflitos_salvos?: number;
  bancada_id?: string;
  item_uuid?: string | null;
  conversa_uuid?: string | null;
  device_id?: string;
  device_nome?: string;
  atualizado_em?: string;
  conversa_uuid_alvo?: string;
  mandatario_geracao?: number;
  dados?: Record<string, unknown>;
  arquivo_uuid?: string;
  caminho_relativo?: string;
  caminho_backup?: string | null;
  bytes_baixados?: number;
  tamanho_bytes?: number;
  progresso_pct?: number;
  direcao?: "down" | "up";
}


function descreverRota(r: Rota): string {
  switch (r.v) {
    case "item": return `documento (id ${r.id})`;
    case "visao": return `visão (id ${r.id})`;
    case "terminal": return r.programa ? `agente ${r.programa} no terminal` : "terminal";
    case "arquivos": return `arquivo/pasta ${r.arquivo ?? r.raiz}`;
    case "pastas": return `árvore da pasta ${r.raiz}`;
    case "site": return `site ${r.url}`;
    case "conversa": return `conversa ${r.id}`;
    case "chat": return "Swarm";
    case "tela": return `tela remota de ${r.nome}`;
    default: return r.v;
  }
}

/** Onde um painel fica, em palavras e porcentagens (num quadrado de 1000 × 1000). */
function ondeFica(r: P.Retangulo): string {
  const [x0, x1, y0, y1] = [r.x / 10, (r.x + r.w) / 10, r.y / 10, (r.y + r.h) / 10].map(Math.round);
  const h = x0 <= 1 && x1 >= 99 ? "largura toda" : x0 <= 1 ? "esquerda" : x1 >= 99 ? "direita" : "meio";
  const v = y0 <= 1 && y1 >= 99 ? "" : y0 <= 1 ? ", em cima" : y1 >= 99 ? ", embaixo" : ", no meio da altura";
  return `${h}${v}: x ${x0}–${x1}%, y ${y0}–${y1}%`;
}

/** O que está na tela, em texto, para o agente saber onde o usuário está. */
export function descreverTela(ws: W.Bancadas, workspaces: Workspaces | null, visoes: Visao[] | null, zoom = 100): string {
  const l: string[] = [];
  if (workspaces?.ativa) l.push(`Workspace aberto: ${workspaces.ativa.nome} (${workspaces.ativa.caminho}).`);
  const outras = workspaces?.workspaces.filter((b) => b.caminho !== workspaces.ativa?.caminho).map((b) => b.nome) ?? [];
  if (outras.length) l.push(`Outros workspaces: ${outras.join(", ")}.`);
  if (visoes?.length) l.push(`Visões no menu: ${visoes.map((v) => v.nome).join(", ")}.`);
  const nomeWs = (k: string) => (k === W.GERAL ? "a do workspace" : `a do documento "${ws.info[k]?.titulo ?? k}"`);
  l.push(`Bancada ativa: ${nomeWs(ws.ativo)}. Abertas: ${ws.abertos.map(nomeWs).join("; ")}.`);
  const e = ws.estados[ws.ativo];
  if (e) {
    const ativa = janelaAtiva(e);
    // painéis numerados (0, 1, 2... na ordem de leitura) e cada janela com o id dela: o agente fecha/foca pelo id e
    // abre no painel certo (tela: fechar/focar com janela, abrir com painel)
    // a aba que o Paulo está olhando ("esse aqui"): a janela ativa do painel com o foco
    if (ativa) {
      const m = e.metades.findIndex((x) => x.janelas.some((j) => j.id === ativa.id));
      l.push(`Aba atual (a que o Paulo está vendo agora): janela "${ativa.id}" no painel ${m}: "${ativa.titulo ?? "…"}" — ${descreverRota(rotaDe(ativa))}.`);
    } else l.push("Aba atual: nenhuma (painel vazio).");
    l.push(`Painéis: ${e.metades.length} (numerados na ordem de leitura, de cima para baixo e da esquerda para a direita); foco no painel ${e.foco}.`);
    // onde cada painel fica, como se todos estivessem à vista
    const geo = e.arranjo ? P.geometria(e.arranjo, { x: 0, y: 0, w: 1000, h: 1000 }, () => true, 0).grupos : null;
    e.metades.forEach((m, i) => {
      const js = m.janelas.map((j, pos) => `posição ${pos + 1}, janela "${j.id}"${j.id === ativa?.id ? " [em foco]" : ""}${j.fixada ? " [fixada]" : ""}${j.id === e.expandida ? " [expandida]" : ""}: "${j.titulo ?? "…"}" — ${descreverRota(rotaDe(j))}`);
      const r = m.id ? geo?.get(m.id) : undefined;
      l.push(`Painel ${i}${e.metades.length > 1 && r ? ` (${ondeFica(r)})` : ""}${m.escondida ? " [escondido pelo Paulo]" : ""}, modo ${m.modo}: ${js.length ? js.join(" · ") : "vazio"}.`);
    });
  }
  l.push(`Zoom (tamanho da letra): ${zoom}%${zoom === 100 ? " (o normal)" : ""}.`);
  return l.join("\n");
}

interface Troca {
  pedido: string;
  resposta?: string;
  erro?: string;
  segundos?: number;
  agente?: string;
}

/**
 * Comando do app: o usuário escreve (ou dita, com Win+H) o que quer e um agente faz pelo MCP — trocar de workspace,
 * abrir itens, criar coisas, arrumar o painel. Não é de nenhum workspace. A conversa fica guardada e as últimas trocas
 * vão junto, então dá para dizer "abre aquele" ou "agora muda o status dele".
 */
export function ComandoAgente({ descricao }: { descricao: string }) {
  const [aberto, setAberto] = useState(false);
  const [texto, setTexto] = useState("");
  const caixa = useRef<HTMLTextAreaElement>(null);
  const ditado = useCampoDitado(caixa, texto, setTexto);
  const [conversa, setConversa] = useState<Troca[]>(() => ler<Troca[]>("comando.conversa", []));
  const [agentes, setAgentes] = useState<AgenteCli[] | null>(null);
  const [agente, setAgente] = useState<string>(() => ler("comando.agente", ""));
  const [trabalhando, setTrabalhando] = useState<{ desde: number; ctl: AbortController } | null>(null);
  const [, setTique] = useState(0);
  const fim = useRef<HTMLDivElement>(null);
  const abertoRef = useRef(aberto);
  abertoRef.current = aberto;

  useEffect(() => guardar("comando.conversa", conversa.slice(-30)), [conversa]);
  useEffect(() => guardar("comando.agente", agente), [agente]);

  // botão da barra de título e o atalho
  useEffect(() => {
    const abrir = () => setAberto((a) => !a);
    const tecla = (e: KeyboardEvent) => {
      if (bate("comando", e)) { e.preventDefault(); setAberto((a) => !a); }
      else if (e.key === "Escape" && abertoRef.current) setAberto(false);
    };
    window.addEventListener("atelier:comando", abrir);
    window.addEventListener("keydown", tecla);
    return () => { window.removeEventListener("atelier:comando", abrir); window.removeEventListener("keydown", tecla); };
  }, []);

  const [pedidos, setPedidos] = useState<{ arquivo: string; abertos: number } | null>(null);
  useEffect(() => {
    if (!aberto) return;
    api.pedidos().then(setPedidos).catch(() => {});
    api.agentes().then((r) => {
      const l = r.agentes.filter((a) => a.comando);
      setAgentes(l);
      if (!l.some((a) => a.id === agente)) setAgente(l[0]?.id ?? "");
    }).catch(() => setAgentes([]));
    window.setTimeout(() => caixa.current?.focus(), 0);
  }, [aberto]); // eslint-disable-line react-hooks/exhaustive-deps

  // com chaves: no WebView2 novo o scrollIntoView devolve uma Promise, e o React a chamaria como limpeza ao fechar
  useEffect(() => { fim.current?.scrollIntoView({ block: "end" }); }, [conversa, aberto, trabalhando]);
  useEffect(() => {
    if (!trabalhando) return;
    const t = window.setInterval(() => setTique((n) => n + 1), 1000);
    return () => window.clearInterval(t);
  }, [trabalhando]);

  // a caixa cresce com o texto (até um limite)
  useEffect(() => {
    const c = caixa.current;
    if (!c) return;
    c.style.height = "auto";
    c.style.height = `${Math.min(c.scrollHeight, 220)}px`;
  }, [texto, aberto]);

  const enviar = async (dito?: string) => {
    const pedido = (dito ?? texto).trim();
    if (!pedido || trabalhando || !agente) return;
    const nome = agentes?.find((a) => a.id === agente)?.nome ?? agente;
    const anteriores = conversa.filter((t) => t.resposta).slice(-6).map((t) => ({ pedido: t.pedido, resposta: t.resposta! }));
    // na memória também só as últimas 30 (o que fica gravado já era cortado assim)
    setConversa((c) => [...c, { pedido, agente: nome }].slice(-30));
    setTexto("");
    const ctl = new AbortController();
    setTrabalhando({ desde: Date.now(), ctl });
    const marcar = (d: Partial<Troca>) => setConversa((c) => c.map((t, i) => (i === c.length - 1 ? { ...t, ...d } : t)));
    try {
      const r = await api.comando({ agente, pedido, contexto: descricao, conversa: anteriores }, ctl.signal);
      const resposta = r.saida.trim() || "(o agente terminou sem dizer nada)";
      marcar({ resposta, segundos: r.segundos });
      if (!abertoRef.current) avisar(`${nome}: ${resposta.slice(0, 200)}`);
    } catch (e) {
      const erro = ctl.signal.aborted ? "Cancelado." : e instanceof Error ? e.message : String(e);
      marcar({ erro });
      if (!abertoRef.current && !ctl.signal.aborted) avisar(`O comando falhou: ${erro}`);
    } finally {
      setTrabalhando(null);
    }
  };

  const teclas = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); enviar(); return; }
    // ↑ com a caixa vazia: traz o último pedido para editar e mandar de novo
    if (e.key === "ArrowUp" && !texto) {
      const ultimo = [...conversa].reverse().find((t) => t.pedido)?.pedido;
      if (ultimo) { e.preventDefault(); setTexto(ultimo); }
    }
  };

  if (!aberto) return null;
  const nomeAtalho = combinacao("comando");
  return (
    <div className="comando" role="dialog" aria-label="Comando para o agente">
      <div className="comando-cabeca">
        <Sparkles size={16} />
        <strong>Comando</strong>
        {agentes && agentes.length > 0 && (
          <Seletor className="campo comando-agente" value={agente} aoMudar={setAgente} title="Qual agente faz">
            {agentes.map((a) => <option key={a.id} value={a.id}>{a.nome}</option>)}
          </Seletor>
        )}
        <span className="espaco" />
        {pedidos && pedidos.abertos > 0 && (
          <button
            className="btn comando-pedidos"
            title="O que os agentes não conseguiram fazer pelo atelier (vira lista de recursos)"
            onClick={() => { window.dispatchEvent(new Event("atelier:pedidos")); setAberto(false); }}
          >
            {pedidos.abertos} {pedidos.abertos === 1 ? "pedido anotado" : "pedidos anotados"}
          </button>
        )}
        {conversa.length > 0 && !trabalhando && (
          <button className="btn-icone" title="Nova conversa (esquece as anteriores)" onClick={() => setConversa([])}><RotateCcw size={14} /></button>
        )}
        <button className="btn-icone" title={`Fechar (Esc ou ${nomeAtalho}); o agente continua trabalhando`} onClick={() => setAberto(false)}><X size={15} /></button>
      </div>

      {agentes && agentes.length === 0 ? (
        <div className="comando-vazio">
          <span>
            Nenhum agente ligado como <strong>Comando</strong>. Em Configurações → Integrações, instale o MCP num agente
            (Claude Code, Codex…) e marque “Comando”.
          </span>
          <button className="btn" onClick={() => { setAberto(false); window.dispatchEvent(new CustomEvent("atelier:config", { detail: "integracoes" })); }}>Abrir Integrações</button>
        </div>
      ) : (
        <>
          {conversa.length > 0 && (
            <div className="comando-conversa">
              {conversa.map((t, i) => (
                <div key={i} className="comando-troca">
                  <div className="comando-pedido">{t.pedido}</div>
                  {t.resposta && <div className="comando-resposta">{t.resposta}{t.segundos != null && <span className="comando-tempo"> · {t.agente} · {t.segundos} s</span>}</div>}
                  {t.erro && <div className="comando-resposta erro">{t.erro}</div>}
                </div>
              ))}
              {trabalhando && (
                <div className="comando-trabalhando">
                  <span className="pontinho" /> Trabalhando… {Math.round((Date.now() - trabalhando.desde) / 1000)} s
                  <button className="btn" onClick={() => trabalhando.ctl.abort()}><Square size={12} /> Parar</button>
                </div>
              )}
              <div ref={fim} />
            </div>
          )}
          <div className="comando-entrada">
            <textarea
              ref={caixa}
              className="campo"
              rows={1}
              value={texto}
              placeholder="Ex.: vai no workspace Firefly e cria um personagem chamado Kaylee, mecânica da nave…"
              onChange={(e) => setTexto(e.target.value)}
              onKeyDown={teclas}
              disabled={!agente}
            />
            <BotaoDitado campo={ditado.campo} visitado={ditado.visitado} controle={ditado.controle} aoEnviar={enviar} destino="Comando" />
            <button className="btn primario" onClick={() => { if (!ditado.enviarDitando()) enviar(); }} disabled={(!ditado.ditando && !texto.trim()) || !!trabalhando || !agente}>Mandar</button>
          </div>
          <div className="comando-dica">
            Enter manda · Shift+Enter quebra a linha · ↑ edita o último pedido · <Mic size={11} /> o microfone dita (dá para editar antes de mandar)
          </div>
        </>
      )}
    </div>
  );
}
