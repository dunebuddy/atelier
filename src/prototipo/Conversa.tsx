// Protótipo da conversa com agentes (dados de mentira). Nada aqui fala com o núcleo: é para ajustar o desenho.
import { createContext, useContext, useEffect, useMemo, useRef, useState } from "react";
import { marked } from "marked";
import {
  ArrowUp, AtSign, Brain, Check, ChevronDown, ChevronRight, Circle, CircleDot, Copy, FileText, FolderTree, GitBranch,
  ListChecks, PanelLeftClose, PanelLeftOpen, PanelRight, PanelRightDashed, MonitorCog, Loader2, Mic, MoreHorizontal, Paperclip, Pencil, Plus, RotateCcw, Search, Slash, Sparkles,
  Square, SquareTerminal, Wrench, Zap,
} from "lucide-react";

// ícones oficiais dos agentes (SVG do @lobehub/icons, MIT)
import iconeClaude from "../assets/agentes/claude.svg";
import svgOpenai from "../assets/agentes/openai.svg?raw";
import iconeAntigravity from "../assets/agentes/antigravity.svg";

// ---------- dados de mentira ----------

type AgenteId = "claude" | "codex" | "antigravity";
// mono: ícone de uma cor só (o SVG em texto, com currentColor), desenhado na cor do texto do tema (o da OpenAI, no Codex)
const AGENTES: Record<AgenteId, { nome: string; modelo: string; cor: string; icone: string; mono?: boolean; limite: number }> = {
  claude: { nome: "Claude Code", modelo: "Opus 5.5", cor: "var(--ag-claude)", icone: iconeClaude, limite: 200_000 },
  codex: { nome: "Codex", modelo: "gpt-5.3-codex", cor: "var(--ag-codex)", icone: svgOpenai, mono: true, limite: 272_000 },
  antigravity: { nome: "Antigravity", modelo: "Gemini 3 Pro", cor: "var(--ag-antigravity)", icone: iconeAntigravity, limite: 1_000_000 },
};

type Tarefa = { texto: string; estado: "feita" | "fazendo" | "pendente" };
type Ferramenta = {
  t: "ferramenta"; tipo: "ler" | "editar" | "comando" | "buscar" | "mcp"; titulo: string; detalhe?: string;
  estado: "ok" | "rodando" | "erro"; diff?: Linha[]; arquivo?: string; saida?: string;
};
type Linha = { linha: string; tipo: "+" | "-" | " " };
type Evento =
  | { t: "usuario"; texto: string; anexos?: string[]; hora: string }
  | { t: "agente"; agente: AgenteId; texto: string; pensamento?: string; hora: string }
  | Ferramenta
  | { t: "plano"; agente: AgenteId; resumo: string }
  | { t: "troca"; de: AgenteId; para: AgenteId; tokens: number }
  | { t: "pergunta"; titulo: string; opcoes: { rotulo: string; detalhe: string }[]; multipla?: boolean; respondida?: number }
  | { t: "grafico"; titulo: string; serie: { rotulo: string; valor: number }[]; unidade: string }
  | { t: "cartoes"; itens: { rotulo: string; valor: string; nota?: string; tom?: "bom" | "ruim" }[] };

const TAREFAS: Tarefa[] = [
  { texto: "Ler o fluxo atual de cobrança e as dívidas abertas", estado: "feita" },
  { texto: "Montar a consulta das dívidas por credor", estado: "feita" },
  { texto: "Criar a visão “Dívidas por mês” com gráfico", estado: "feita" },
  { texto: "Anotar no documento o que mudou", estado: "fazendo" },
  { texto: "Conferir com o Paulo e ajustar", estado: "pendente" },
];

const EVENTOS: Evento[] = [
  { t: "usuario", hora: "09:12", texto: "Bora organizar as dívidas: quero ver quanto devo por mês e para quem, e uma visão que eu abra todo dia." },
  {
    t: "agente", agente: "claude", hora: "09:12",
    pensamento: "Ele quer duas coisas: um panorama por mês e por credor, e uma visão fixa. Primeiro leio o que já existe no workspace e nas conversas do pai (Finanças 2026) para não repetir decisão.",
    texto: "Vou fazer em passos, e marco cada um aqui embaixo conforme for andando.",
  },
  { t: "plano", agente: "claude", resumo: "Plano criado · 5 tarefas" },
  { t: "ferramenta", tipo: "mcp", titulo: "atelier · conversas", detalhe: "Leu 2 conversas da árvore: “Finanças 2026” (pai) e “Cartões” (irmão)", estado: "ok" },
  { t: "ferramenta", tipo: "mcp", titulo: "atelier · consultar", detalhe: "tipo = Dívida, status ≠ Quitada → 14 documentos", estado: "ok" },
  {
    t: "agente", agente: "claude", hora: "09:13",
    texto: "Na conversa do **Cartões** você decidiu que o rotativo entra como dívida separada. Mantive isso. Por mês, o total fica assim:",
  },
  { t: "grafico", titulo: "Dívidas por mês (R$)", unidade: "R$", serie: [
    { rotulo: "jan", valor: 4200 }, { rotulo: "fev", valor: 3900 }, { rotulo: "mar", valor: 3650 }, { rotulo: "abr", valor: 3100 },
    { rotulo: "mai", valor: 2800 }, { rotulo: "jun", valor: 2350 },
  ] },
  { t: "cartoes", itens: [
    { rotulo: "Total aberto", valor: "R$ 20.000", nota: "14 dívidas" },
    { rotulo: "Maior credor", valor: "Banco X", nota: "R$ 8.400" },
    { rotulo: "Queda em 6 meses", valor: "−44%", tom: "bom" },
  ] },
  {
    t: "pergunta", titulo: "Como você quer a visão do dia a dia?",
    opcoes: [
      { rotulo: "Quadro por credor", detalhe: "uma coluna por credor, cartões com valor e vencimento" },
      { rotulo: "Tabela por vencimento", detalhe: "a próxima a vencer em cima, com total do mês" },
      { rotulo: "Calendário", detalhe: "os vencimentos no mês, com a cor do credor" },
    ],
    respondida: 1,
  },
  { t: "usuario", hora: "09:15", texto: "Tabela por vencimento. E põe a cor do credor na linha." },
  { t: "ferramenta", tipo: "editar", titulo: "Criou consulta-dividas.sql", arquivo: "consulta-dividas.sql", estado: "ok", diff: [
    { tipo: "+", linha: "select credor, strftime('%Y-%m', vencimento) as mes, sum(valor) as total" },
    { tipo: "+", linha: "from dividas where status <> 'Quitada'" },
    { tipo: "+", linha: "group by credor, mes order by mes;" },
  ] },
  { t: "ferramenta", tipo: "editar", titulo: "Editou visao-dividas.json", arquivo: "visao-dividas.json", estado: "ok", diff: [
    { tipo: " ", linha: '  "layout": "tabela",' },
    { tipo: "-", linha: '  "ordem": [{ "prop": "titulo" }],' },
    { tipo: "+", linha: '  "ordem": [{ "prop": "vencimento", "dir": "asc" }],' },
    { tipo: "+", linha: '  "cor_da_linha": "credor",' },
    { tipo: " ", linha: '  "colunas": ["titulo", "credor", "valor", "vencimento"]' },
  ] },
  { t: "ferramenta", tipo: "comando", titulo: "Rodou bun run teste", estado: "ok", saida: "✓ 59 testes passaram (1,8 s)" },
  { t: "troca", de: "claude", para: "codex", tokens: 41_200 },
  {
    t: "agente", agente: "codex", hora: "10:02",
    texto: "Li a conversa inteira. Fico com a tarefa 3 (a visão com gráfico) e sigo do ponto em que o Claude parou: a tabela já está ordenada por vencimento com a cor do credor.",
  },
  { t: "ferramenta", tipo: "buscar", titulo: "Procurou “cor_da_linha”", detalhe: "3 resultados em src/", estado: "ok" },
  { t: "ferramenta", tipo: "editar", titulo: "Editou visao-dividas.json", arquivo: "visao-dividas.json", estado: "ok", diff: [
    { tipo: " ", linha: '  "cor_da_linha": "credor",' },
    { tipo: "+", linha: '  "grafico": { "tipo": "barra", "x": "mes", "y": "total" },' },
  ] },
  { t: "agente", agente: "codex", hora: "10:04", texto: "A tabela ganhou o gráfico por mês em cima. Falta anotar no documento e conferir com você." },
  { t: "usuario", hora: "10:20", texto: "Passa pro Antigravity terminar, quero ver como ele anota." },
  { t: "troca", de: "codex", para: "antigravity", tokens: 52_300 },
  {
    t: "agente", agente: "antigravity", hora: "10:21",
    pensamento: "A conversa já tem a visão pronta. Faltam as tarefas 4 e 5: anotar no documento e conferir. Vou anotar em tópicos curtos.",
    texto: "Peguei daqui. Vou anotar no documento **Dívidas** o que mudou e depois te mostro para conferir.",
  },
  { t: "ferramenta", tipo: "mcp", titulo: "atelier · anotar", detalhe: "#a3f9c21 Dívidas: visão nova “Dívidas por mês”, consulta por credor", estado: "rodando" },
];

const CONVERSAS = [
  { grupo: "Este workspace", itens: [
    { titulo: "Organizar as dívidas", agente: "antigravity" as AgenteId, quando: "agora", ativa: true },
    { titulo: "Renegociação do Banco X", agente: "claude" as AgenteId, quando: "ontem" },
  ] },
  { grupo: "Pai · Finanças 2026", itens: [
    { titulo: "Orçamento do ano", agente: "antigravity" as AgenteId, quando: "3 dias" },
  ] },
  { grupo: "Irmãos", itens: [
    { titulo: "Cartões: rotativo e anuidade", agente: "claude" as AgenteId, quando: "1 semana" },
    { titulo: "Investimentos", agente: "codex" as AgenteId, quando: "2 semanas" },
  ] },
  { grupo: "Filhos", itens: [
    { titulo: "Planilha do Banco X", agente: "claude" as AgenteId, quando: "ontem" },
  ] },
];

// ---------- peças ----------

function Selo({ agente, tamanho = 22 }: { agente: AgenteId; tamanho?: number }) {
  const a = AGENTES[agente];
  if (a.mono) return <span className="cv-selo mono" role="img" aria-label={a.nome} title={a.nome} style={{ width: tamanho, height: tamanho }} dangerouslySetInnerHTML={{ __html: a.icone }} />;
  return <img className="cv-selo" src={a.icone} alt={a.nome} title={a.nome} width={tamanho} height={tamanho} draggable={false} />;
}

function Markdown({ texto }: { texto: string }) {
  const html = useMemo(() => marked.parse(texto, { async: false }) as string, [texto]);
  return <div className="cv-md" dangerouslySetInnerHTML={{ __html: html }} />;
}

/** Medidor do contexto: anel + número; clicando, o detalhe e o botão de compactar. */
function Contexto({ usado, limite }: { usado: number; limite: number }) {
  const [aberto, setAberto] = useState(false);
  const p = Math.min(1, usado / limite);
  const tom = p > 0.85 ? "ruim" : p > 0.65 ? "atencao" : "bom";
  const r = 7, c = 2 * Math.PI * r;
  return (
    <div className="cv-contexto-caixa">
      <button className={`cv-contexto ${tom}`} onClick={() => setAberto(!aberto)} title="Contexto usado nesta conversa">
        <svg width="18" height="18" viewBox="0 0 18 18">
          <circle cx="9" cy="9" r={r} className="trilho" />
          <circle cx="9" cy="9" r={r} className="cheio" strokeDasharray={`${c * p} ${c}`} transform="rotate(-90 9 9)" />
        </svg>
        {Math.round(p * 100)}%
      </button>
      {aberto && (
        <div className="cv-pop cv-contexto-pop">
          <div className="cv-pop-titulo">Contexto</div>
          <div className="cv-barra"><span className={tom} style={{ width: `${p * 100}%` }} /></div>
          <div className="cv-linha-num"><span>{(usado / 1000).toFixed(1)} mil de {(limite / 1000).toFixed(0)} mil tokens</span><b>{Math.round(p * 100)}%</b></div>
          <div className="cv-composicao">
            <div><i style={{ background: "var(--t-blue)" }} />Instruções e ferramentas<span>18,2 mil</span></div>
            <div><i style={{ background: "var(--t-purple)" }} />Conversa<span>{((usado - 30200) / 1000).toFixed(1)} mil</span></div>
            <div><i style={{ background: "var(--t-orange)" }} />Arquivos lidos<span>12,0 mil</span></div>
          </div>
          <p className="cv-dica">{tom === "bom" ? "Folgado. Compacte quando passar de 80%." : "Está enchendo: compactar resume a conversa e libera espaço."}</p>
          <button className="cv-botao" onClick={() => setAberto(false)}><Zap size={14} /> Compactar agora</button>
        </div>
      )}
    </div>
  );
}

function SeletorAgente({ agente, trocar }: { agente: AgenteId; trocar: (a: AgenteId) => void }) {
  const [aberto, setAberto] = useState(false);
  const a = AGENTES[agente];
  return (
    <div className="cv-agente-caixa">
      <button className="cv-agente" onClick={() => setAberto(!aberto)}>
        <Selo agente={agente} tamanho={18} /> {a.nome} <span className="cv-fraco">{a.modelo}</span> <ChevronDown size={13} />
      </button>
      {aberto && (
        <div className="cv-pop cv-agente-pop">
          <div className="cv-pop-titulo">Continuar com</div>
          {(Object.keys(AGENTES) as AgenteId[]).map((id) => (
            <button key={id} className={`cv-pop-item${id === agente ? " atual" : ""}`} onClick={() => { trocar(id); setAberto(false); }}>
              <Selo agente={id} tamanho={20} />
              <span className="cv-pop-texto"><b>{AGENTES[id].nome}</b><span>{AGENTES[id].modelo}</span></span>
              {id === agente && <Check size={14} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** Diffs: recolhidos por padrão e abertos no próprio fio, na largura toda. A lista "Arquivos mudados" da direita é
 *  atalho: clicar num arquivo rola o fio até a última edição dele e abre a mudança ali. */
const Diffs = createContext<{ pedido: { evento: number; vez: number } | null }>({ pedido: null });

function Diff({ linhas }: { linhas: Linha[] }) {
  return <pre className="cv-diff">{linhas.map((l, i) => <div key={i} className={l.tipo === "+" ? "mais" : l.tipo === "-" ? "menos" : ""}><span>{l.tipo}</span>{l.linha}</div>)}</pre>;
}

function contar(linhas?: Linha[]) {
  return { mais: linhas?.filter((l) => l.tipo === "+").length ?? 0, menos: linhas?.filter((l) => l.tipo === "-").length ?? 0 };
}

function Stat({ linhas }: { linhas?: Linha[] }) {
  const { mais, menos } = contar(linhas);
  return <span className="cv-diffstat">{mais > 0 && <b className="mais">+{mais}</b>} {menos > 0 && <b className="menos">−{menos}</b>}</span>;
}

function ItemFerramenta({ e, i }: { e: Ferramenta; i: number }) {
  const { pedido } = useContext(Diffs);
  const [aberto, setAberto] = useState(false);
  const [destacado, setDestacado] = useState(false);
  const caixa = useRef<HTMLDivElement>(null);
  // pedido da lista de arquivos: abre, rola até aqui e pisca o contorno
  useEffect(() => {
    if (pedido?.evento !== i) return;
    setAberto(true);
    setDestacado(true);
    requestAnimationFrame(() => caixa.current?.scrollIntoView({ behavior: "smooth", block: "center" }));
    const t = setTimeout(() => setDestacado(false), 1600);
    return () => clearTimeout(t);
  }, [pedido, i]);
  const Icone = { ler: FileText, editar: Pencil, comando: SquareTerminal, buscar: Search, mcp: Sparkles }[e.tipo];
  const temCorpo = !!(e.diff || e.saida);
  return (
    <div ref={caixa} className={`cv-ferramenta ${e.estado}${destacado ? " destacado" : ""}`}>
      <button className="cv-ferr-linha" onClick={() => temCorpo && setAberto(!aberto)}>
        <span className="cv-ferr-icone">{e.estado === "rodando" ? <Loader2 size={13} className="gira" /> : <Icone size={13} />}</span>
        <span className="cv-ferr-titulo">{e.titulo}</span>
        {e.detalhe && <span className="cv-ferr-detalhe">{e.detalhe}</span>}
        {e.diff && <Stat linhas={e.diff} />}
        {temCorpo && (aberto ? <ChevronDown size={13} /> : <ChevronRight size={13} />)}
      </button>
      {aberto && e.diff && <Diff linhas={e.diff} />}
      {aberto && e.saida && <pre className="cv-saida">{e.saida}</pre>}
    </div>
  );
}

function Grafico({ e }: { e: Extract<Evento, { t: "grafico" }> }) {
  const max = Math.max(...e.serie.map((s) => s.valor));
  return (
    <div className="cv-cartao cv-grafico">
      <div className="cv-cartao-titulo">{e.titulo}</div>
      <div className="cv-barras">
        {e.serie.map((s) => (
          <div key={s.rotulo} className="cv-barra-col" title={`${s.rotulo}: R$ ${s.valor.toLocaleString("pt-BR")}`}>
            <span className="valor">{(s.valor / 1000).toFixed(1)}k</span>
            <div className="cv-barra-v" style={{ height: `${(s.valor / max) * 100}%` }} />
            <span className="rotulo">{s.rotulo}</span>
          </div>
        ))}
      </div>
    </div>
  );
}

function Pergunta({ e }: { e: Extract<Evento, { t: "pergunta" }> }) {
  const [escolha, setEscolha] = useState<number | undefined>(e.respondida);
  return (
    <div className="cv-cartao cv-pergunta">
      <div className="cv-cartao-titulo"><CircleDot size={14} /> {e.titulo}</div>
      {e.opcoes.map((o, i) => (
        <button key={i} className={`cv-opcao${escolha === i ? " escolhida" : ""}`} onClick={() => setEscolha(i)} disabled={e.respondida != null}>
          <span className="cv-opcao-marca">{escolha === i ? <Check size={12} /> : i + 1}</span>
          <span><b>{o.rotulo}</b><span>{o.detalhe}</span></span>
        </button>
      ))}
      {e.respondida == null && <input className="cv-opcao-livre" placeholder="Outra coisa… (escreva ou dite)" />}
    </div>
  );
}

/** Tudo o que um agente faz entre duas mensagens do Paulo (ou uma troca) vira um bloco só, com o nome dele em cima,
 *  fundo tingido e a barrinha na cor dele descendo do ícone. */
type Grupo = { t: "solto"; e: Evento; i: number } | { t: "bloco"; agente: AgenteId; hora?: string; itens: { e: Evento; i: number }[] };
function agrupar(eventos: Evento[], inicial: AgenteId): Grupo[] {
  const grupos: Grupo[] = [];
  let atual = inicial;
  eventos.forEach((e, i) => {
    if (e.t === "usuario" || e.t === "troca") {
      if (e.t === "troca") atual = e.para;
      grupos.push({ t: "solto", e, i });
      return;
    }
    if (e.t === "agente") atual = e.agente;
    const ultimo = grupos[grupos.length - 1];
    if (ultimo?.t === "bloco" && ultimo.agente === atual) ultimo.itens.push({ e, i });
    else grupos.push({ t: "bloco", agente: atual, itens: [{ e, i }] });
    const bloco = grupos[grupos.length - 1] as Extract<Grupo, { t: "bloco" }>;
    if (!bloco.hora && e.t === "agente") bloco.hora = e.hora;
  });
  return grupos;
}

function Bloco({ agente, hora, children }: { agente: AgenteId; hora?: string; children: React.ReactNode }) {
  return (
    <div className={`cv-bloco ag-${agente}`}>
      <div className="cv-autor"><Selo agente={agente} /> <b>{AGENTES[agente].nome}</b> {hora && <span className="cv-fraco">{hora}</span>}</div>
      {children}
    </div>
  );
}

function MostrarEvento({ e, i }: { e: Evento; i: number }) {
  switch (e.t) {
    case "usuario":
      return (
        <div className="cv-msg cv-usuario">
          <div className="cv-balao">{e.texto}</div>
          <div className="cv-acoes-msg"><span>{e.hora}</span><button title="Editar e reenviar"><Pencil size={12} /></button><button title="Copiar"><Copy size={12} /></button><button title="Voltar para aqui (desfaz o que veio depois)"><RotateCcw size={12} /></button></div>
        </div>
      );
    case "agente":
      return (
        <div className="cv-msg cv-agente-msg">
          {e.pensamento && <Pensamento texto={e.pensamento} />}
          <Markdown texto={e.texto} />
        </div>
      );
    case "ferramenta":
      return <ItemFerramenta e={e} i={i} />;
    case "plano":
      return <div className="cv-evento-plano"><ListChecks size={13} /> {e.resumo}</div>;
    case "troca":
      return (
        <div className="cv-troca">
          <span className="linha" />
          <span className="cv-troca-texto"><Selo agente={e.de} tamanho={16} /> <ArrowUp size={12} style={{ transform: "rotate(90deg)" }} /> <Selo agente={e.para} tamanho={16} /> Continuou no <b>{AGENTES[e.para].nome}</b></span>
          <span className="linha" />
        </div>
      );
    case "pergunta":
      return <Pergunta e={e} />;
    case "grafico":
      return <Grafico e={e} />;
    case "cartoes":
      return (
        <div className="cv-cartoes">
          {e.itens.map((c) => (
            <div key={c.rotulo} className="cv-cartao cv-stat">
              <span className="rotulo">{c.rotulo}</span>
              <b className={c.tom}>{c.valor}</b>
              {c.nota && <span className="nota">{c.nota}</span>}
            </div>
          ))}
        </div>
      );
  }
}

function Pensamento({ texto }: { texto: string }) {
  const [aberto, setAberto] = useState(false);
  return (
    <div className="cv-pensamento">
      <button onClick={() => setAberto(!aberto)}><Brain size={13} /> Pensou por 4 s {aberto ? <ChevronDown size={12} /> : <ChevronRight size={12} />}</button>
      {aberto && <p>{texto}</p>}
    </div>
  );
}

/** A lista de tarefas do agente, presa em cima da caixa de escrever (o jeito do Antigravity). */
function Plano({ tarefas, agente, lateral }: { tarefas: Tarefa[]; agente: AgenteId; lateral?: boolean }) {
  const [aberto, setAberto] = useState(true);
  const feitas = tarefas.filter((t) => t.estado === "feita").length;
  const atual = tarefas.find((t) => t.estado === "fazendo");
  return (
    <div className={`cv-plano${aberto ? " aberto" : ""}${lateral ? " lateral" : ""}`}>
      <button className="cv-plano-cab" onClick={() => setAberto(!aberto)}>
        <ListChecks size={14} />
        <b>Tarefas</b>
        <span className="cv-plano-prog"><span style={{ width: `${(feitas / tarefas.length) * 100}%` }} /></span>
        <span className="cv-fraco">{feitas} de {tarefas.length}</span>
        {!aberto && atual && <span className="cv-plano-atual"><Loader2 size={12} className="gira" /> {atual.texto}</span>}
        <span style={{ marginLeft: "auto" }}>{aberto ? <ChevronDown size={14} /> : <ChevronRight size={14} />}</span>
      </button>
      {aberto && (
        <ol className="cv-tarefas">
          {tarefas.map((t, i) => (
            <li key={i} className={t.estado}>
              <span className="marca">
                {t.estado === "feita" ? <Check size={11} strokeWidth={3} /> : t.estado === "fazendo" ? <Loader2 size={12} className="gira" /> : <Circle size={11} />}
              </span>
              <span className="texto">{t.texto}</span>
              {t.estado === "fazendo" && <Selo agente={agente} tamanho={16} />}
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

function Compositor({ agente, enviar }: { agente: AgenteId; enviar: (t: string) => void }) {
  const [texto, setTexto] = useState("");
  const [ditando, setDitando] = useState(false);
  const ref = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (!ditando) return;
    const frase = "e deixa o total do mês em cima da tabela, em destaque";
    let i = 0;
    const base = texto ? texto + " " : "";
    const id = setInterval(() => { i += 2; setTexto(base + frase.slice(0, i)); if (i >= frase.length) { clearInterval(id); setDitando(false); } }, 60);
    return () => clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ditando]);
  const mandar = () => { if (texto.trim()) { enviar(texto.trim()); setTexto(""); } };
  return (
    <div className={`cv-compositor${ditando ? " ditando" : ""}`}>
      <div className="cv-anexos">
        <span className="cv-chip"><FileText size={12} /> #a3f9c21 Dívidas</span>
        <span className="cv-chip"><FolderTree size={12} /> conversas da árvore</span>
      </div>
      <textarea
        ref={ref} rows={2} value={texto} onChange={(e) => setTexto(e.target.value)}
        placeholder={`Fale com o ${AGENTES[agente].nome}…  ( / comandos · @ documentos e arquivos )`}
        onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); mandar(); } }}
      />
      <div className="cv-comp-barra">
        <button className="cv-icone" title="Anexar arquivo ou imagem"><Paperclip size={16} /></button>
        <button className="cv-icone" title="Mencionar documento ou arquivo"><AtSign size={16} /></button>
        <button className="cv-icone" title="Comandos do agente"><Slash size={16} /></button>
        <span className="cv-modo" title="Modo YOLO: o agente roda tudo sem pedir licença"><Zap size={12} /> YOLO</span>
        <span style={{ flex: 1 }} />
        {ditando && <span className="cv-onda">{Array.from({ length: 14 }, (_, i) => <i key={i} style={{ animationDelay: `${i * 70}ms` }} />)}</span>}
        <button className={`cv-icone cv-mic${ditando ? " ligado" : ""}`} title="Ditado (Ctrl+Espaço)" onClick={() => setDitando(!ditando)}><Mic size={16} /></button>
        <button className="cv-enviar" onClick={mandar} disabled={!texto.trim()} title="Enviar (Enter)"><ArrowUp size={16} /></button>
      </div>
    </div>
  );
}

// ---------- a tela ----------

type Modo = "auto" | "compacto" | "expandido";

/** Compacto, expandido ou automático (expandido quando o painel passa de 2/3 da janela). */
function SeletorModo({ modo, setModo, expandido }: { modo: Modo; setModo: (m: Modo) => void; expandido: boolean }) {
  const [aberto, setAberto] = useState(false);
  // o ícone desenha o layout: a coluna da direita cheia (expandido) ou tracejada (compacto)
  const op: [Modo, string, string, typeof PanelRight][] = [
    ["auto", "Automático", "expandido quando o painel tem 2/3 da janela ou mais", MonitorCog],
    ["compacto", "Compacto", "tarefas e o resto dentro do chat", PanelRightDashed],
    ["expandido", "Expandido", "tarefas e o resto na barra da direita", PanelRight],
  ];
  return (
    <div className="cv-agente-caixa">
      <button className="cv-icone" title={`Layout: ${op.find((o) => o[0] === modo)![1].toLowerCase()}${modo === "auto" ? ` (agora ${expandido ? "expandido" : "compacto"})` : ""}`} onClick={() => setAberto(!aberto)}>
        {expandido ? <PanelRight size={16} /> : <PanelRightDashed size={16} />}
      </button>
      {aberto && (
        <div className="cv-pop">
          <div className="cv-pop-titulo">Layout</div>
          {op.map(([v, nome, nota, Icone]) => (
            <button key={v} className={`cv-pop-item${v === modo ? " atual" : ""}`} onClick={() => { setModo(v); setAberto(false); }}>
              <Icone size={16} />
              <span className="cv-pop-texto"><b>{nome}</b><span>{nota}</span></span>
              {v === modo && <Check size={14} />}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** Largura de uma coluna que se arrasta pela borda (lembrada). `lado` diz de que lado fica a alça. */
function useLargura(chave: string, padrao: number, min: number, max: number) {
  const [l, setL] = useState(() => Number(localStorage.getItem(chave)) || padrao);
  useEffect(() => localStorage.setItem(chave, String(l)), [chave, l]);
  const arrastar = (sinal: 1 | -1) => (e: React.MouseEvent) => {
    e.preventDefault();
    const x0 = e.clientX, l0 = l;
    const mover = (ev: MouseEvent) => setL(Math.min(max, Math.max(min, l0 + sinal * (ev.clientX - x0))));
    const soltar = () => { window.removeEventListener("mousemove", mover); window.removeEventListener("mouseup", soltar); document.body.classList.remove("redimensionando"); };
    document.body.classList.add("redimensionando");
    window.addEventListener("mousemove", mover);
    window.addEventListener("mouseup", soltar);
  };
  return [l, arrastar] as const;
}

export function Prototipo() {
  const [tema, setTema] = useState(() => localStorage.getItem("proto.tema") ?? "nord");
  // a lista de conversas se esconde a qualquer hora (como a barra lateral do atelier); fica lembrado
  const [lista, setLista] = useState(() => localStorage.getItem("proto.lista") !== "0");
  useEffect(() => localStorage.setItem("proto.lista", lista ? "1" : "0"), [lista]);
  // simula o tamanho do painel do atelier na janela: metade (o uso normal), 2/3 ou inteira
  const [tamanho, setTamanho] = useState(() => localStorage.getItem("proto.tamanho") ?? "1/2");
  useEffect(() => localStorage.setItem("proto.tamanho", tamanho), [tamanho]);
  // compacto: tudo dentro do chat · expandido: tarefas e o resto na barra da direita · auto: expandido quando o
  // painel passa de 2/3 da janela
  const [modo, setModo] = useState<Modo>(() => (localStorage.getItem("proto.modo") as Modo) ?? "auto");
  useEffect(() => localStorage.setItem("proto.modo", modo), [modo]);
  const janela = useRef<HTMLDivElement>(null);
  const [fracao, setFracao] = useState(1);
  useEffect(() => {
    const medir = () => janela.current && setFracao(janela.current.offsetWidth / window.innerWidth);
    const ro = new ResizeObserver(medir);
    if (janela.current) ro.observe(janela.current);
    window.addEventListener("resize", medir);
    return () => { ro.disconnect(); window.removeEventListener("resize", medir); };
  }, []);
  const [agente, setAgente] = useState<AgenteId>("antigravity");
  const [eventos, setEventos] = useState<Evento[]>(EVENTOS);
  const [trabalhando, setTrabalhando] = useState(true);
  const rolagem = useRef<HTMLDivElement>(null);
  const [lEsq, arrastarEsq] = useLargura("proto.lEsq", 240, 180, 420);
  const [lDir, arrastarDir] = useLargura("proto.lDir", 280, 220, 480);
  // arquivos mudados na conversa (o último diff de cada um) e o que está aberto na barra da direita
  const arquivos = useMemo(() => {
    const m = new Map<string, { diff: Linha[]; evento: number }>();
    eventos.forEach((e, i) => { if (e.t === "ferramenta" && e.arquivo && e.diff) m.set(e.arquivo, { diff: e.diff, evento: i }); });
    return [...m].map(([arquivo, v]) => ({ arquivo, ...v }));
  }, [eventos]);
  const [pedido, setPedido] = useState<{ evento: number; vez: number } | null>(null);
  const largo = modo === "expandido" || (modo === "auto" && fracao >= 2 / 3 - 0.01);
  useEffect(() => { document.documentElement.dataset.tema = tema; localStorage.setItem("proto.tema", tema); }, [tema]);
  useEffect(() => { rolagem.current?.scrollTo({ top: 1e9 }); }, [eventos.length]);

  const trocar = (para: AgenteId) => {
    if (para === agente) return;
    setEventos((ev) => [...ev, { t: "troca", de: agente, para, tokens: 48_900 }]);
    setAgente(para);
  };
  const enviar = (texto: string) => {
    setEventos((ev) => [...ev, { t: "usuario", texto, hora: "10:05" }]);
    setTrabalhando(true);
    setTimeout(() => setEventos((ev) => [...ev, { t: "agente", agente, hora: "10:05", texto: "Feito: o **total do mês** fica em destaque em cima da tabela. Marquei a tarefa 4 como concluída." }]), 900);
  };

  return (
    <div className="cv-janela" ref={janela} style={{ width: tamanho === "1/2" ? "50%" : tamanho === "2/3" ? "66.67%" : "100%" }}>
      <div className="cv-proto-barra">
        <b>Protótipo</b> · conversa com agentes
        <span style={{ flex: 1 }} />
        {[["1/2", "metade"], ["2/3", "2/3"], ["1", "inteira"]].map(([v, r]) => <button key={v} className={tamanho === v ? "ativo" : ""} onClick={() => setTamanho(v)}>{r}</button>)}
        <span className="cv-proto-sep" />
        {["claro", "escuro", "nord"].map((t) => <button key={t} className={tema === t ? "ativo" : ""} onClick={() => setTema(t)}>{t}</button>)}
      </div>
      <div className="cv-aba-painel">
        <span className="cv-aba ativa"><Selo agente={agente} tamanho={14} /> Organizar as dívidas</span>
        <span className="cv-aba">📄 Dívidas</span>
        <span className="cv-aba">🗂️ Pasta</span>
      </div>
      <div className="cv-corpo">
        {lista && (
          <aside className="cv-lista" style={{ width: lEsq }}>
            <div className="cv-alca direita" onMouseDown={arrastarEsq(1)} title="Arraste para mudar a largura" />
            <div className="cv-lista-cab">
              <b>Conversas</b>
              <button className="cv-icone" title="Nova conversa"><Plus size={15} /></button>
              <button className="cv-icone" title="Esconder as conversas" onClick={() => setLista(false)}><PanelLeftClose size={15} /></button>
            </div>
            <label className="cv-busca"><Search size={13} /><input placeholder="Buscar nas conversas da árvore" /></label>
            {CONVERSAS.map((g) => (
              <div key={g.grupo} className="cv-lista-grupo">
                <div className="cv-lista-rotulo">{g.grupo}</div>
                {g.itens.map((c) => (
                  <button key={c.titulo} className={`cv-lista-item${"ativa" in c && c.ativa ? " ativo" : ""}`}>
                    <Selo agente={c.agente} tamanho={18} />
                    <span className="titulo">{c.titulo}</span>
                    <span className="quando">{c.quando}</span>
                  </button>
                ))}
              </div>
            ))}
          </aside>
        )}
        <div className="cv-meio">
        <section className="cv-chat">
          <header className="cv-cab">
            {!lista && <button className="cv-icone" title="Mostrar as conversas" onClick={() => setLista(true)}><PanelLeftOpen size={16} /></button>}
            <div className="cv-titulo">
              <b>Organizar as dívidas</b>
              <span className="cv-fraco"><GitBranch size={11} /> Dívidas · Finanças 2026</span>
            </div>
            <span style={{ flex: 1 }} />
            <SeletorAgente agente={agente} trocar={trocar} />
            <SeletorModo modo={modo} setModo={setModo} expandido={largo} />
            <Contexto usado={agente === "claude" ? 151_000 : 48_900} limite={AGENTES[agente].limite} />
            <button className="cv-icone" title="Mais"><MoreHorizontal size={16} /></button>
          </header>
          <div className="cv-rolagem" ref={rolagem}>
            <div className="cv-fio">
              <Diffs.Provider value={{ pedido }}>
                {(() => {
                  const grupos = agrupar(eventos, "claude");
                  const fim = grupos[grupos.length - 1];
                  const continua = fim?.t === "bloco" && fim.agente === agente;
                  const trab = trabalhando && (
                    <div className="cv-trabalhando"><span className="pontos"><i /><i /><i /></span> trabalhando na tarefa 4…
                      <button className="cv-parar" onClick={() => setTrabalhando(false)}><Square size={10} fill="currentColor" /> Parar</button>
                    </div>
                  );
                  return (
                    <>
                      {grupos.map((g, k) => g.t === "solto"
                        ? <MostrarEvento key={g.i} e={g.e} i={g.i} />
                        : (
                          <Bloco key={`b${g.itens[0].i}`} agente={g.agente} hora={g.hora}>
                            {g.itens.map(({ e, i }) => <MostrarEvento key={i} e={e} i={i} />)}
                            {k === grupos.length - 1 && continua && trab}
                          </Bloco>
                        ))}
                      {!continua && trab && <Bloco agente={agente}>{trab}</Bloco>}
                    </>
                  );
                })()}
              </Diffs.Provider>
            </div>
          </div>
          <div className="cv-base">
            {!largo && <Plano tarefas={TAREFAS} agente={agente} />}
            <Compositor agente={agente} enviar={enviar} />
            <div className="cv-rodape"><Wrench size={11} /> MCP do atelier ligado · pasta do workspace: ~/atelier/itens/a3f9c21-dividas</div>
          </div>
        </section>
        {largo && (
          <aside className="cv-lateral" style={{ width: lDir }}>
            <div className="cv-alca esquerda" onMouseDown={arrastarDir(-1)} title="Arraste para mudar a largura" />
            <Plano tarefas={TAREFAS} agente={agente} lateral />
            <div className="cv-lateral-secao">
              <div className="cv-lista-rotulo">Arquivos mudados · {arquivos.length}</div>
              {arquivos.map((a) => (
                <button key={a.arquivo} className="cv-arq" title="Ver a mudança no chat"
                  onClick={() => setPedido((p) => ({ evento: a.evento, vez: (p?.vez ?? 0) + 1 }))}>
                  <Pencil size={12} />
                  <span className="nome">{a.arquivo}</span>
                  <Stat linhas={a.diff} />
                </button>
              ))}
            </div>
          </aside>
        )}
        </div>
      </div>
    </div>
  );
}
