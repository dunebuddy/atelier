// A equipe do orquestrador, na barra ao lado do chat: quem está trabalhando, em quê e o que faz agora. Não é um lugar
// para conversar: quem fala com a equipe é o orquestrador, e o Paulo fala com ele. `Retorno`: o relato de uma tarefa no fio.
import { useContext, useEffect, useState } from "react";
import { Check, ChevronDown, Circle, CircleHelp, Clock, ExternalLink, Hand, Hourglass, PackageCheck, RotateCw, Square, Timer, X } from "lucide-react";
import { abrir, avisar, falhou } from "../../ui";
import { api, BASE } from "../../api";
import { useVisivel } from "../../visivel";
import { abrirChamada, IdDaConversa } from "./daConversa";
import { Pontinhos, Selo, Trabalhando } from "./agentes";
import { separar, type Ciclo } from "./ciclo";
import { GrupoRecolhido } from "./GrupoRecolhido";
import { Pendente } from "./Pendencias";
import { AvaliacaoPaulo } from "./QualidadeOrquestrador";
import { resumirCicloTrabalhos, usoDaTarefa } from "./qualidadeOrquestradorLogica";
import "./orquestrador.css";

export interface Trabalho {
  id: number; tarefa: string; agente: string; modelo: string;
  estado: "fila" | "rodando" | "esperando" | "pronta" | "falhou" | "parada" | "interrompida";
  motivo_fila?: "global" | "orquestrador" | "pasta" | null;
  /** quantas vezes o trabalho do título de agora já foi pedido: mais de uma, é uma nova rodada */
  vez: number;
  /** por que este modelo */
  motivo: string;
  /** o que está fazendo agora */
  agora: string;
  /** esperando você permitir alguma coisa */
  espera?: { evento: number; titulo: string; opcoes: { id: string; nome: string; tipo: string }[] } | null;
  /** cresce a cada arquivo que ela muda */
  mudou: number;
  resultado?: string | null; comecou_em?: string | null; terminou_em?: string | null;
  /** os títulos que ela já teve, o mais velho primeiro */
  anteriores?: string[];
  /** esforço pedido, o efetivo e o motivo se não pôde ser aplicado */
  esforco?: string;
  esforco_aplicado?: string;
  esforco_erro?: string;
  /** a saúde da tarefa que roda (watchdog, só na memória): a última atividade (ISO-8601), há quantos segundos, em quê ela
   *  parou e o alerta, se já passou do limite. `alerta` vazio: nada a dizer */
  ultima_atividade_em?: string | null;
  ocioso_seg?: number;
  ocioso_tipo?: "ferramenta_em_curso" | "texto_sem_ferramenta" | "silencio" | null;
  alerta?: "aviso" | "grave" | null;
  /** a medição da tarefa (#103), quando o núcleo já tem: o tipo, os tokens que o agente informou e o custo equivalente em API */
  tipo?: string | null;
  tokens_entrada?: number | null;
  tokens_saida?: number | null;
  tokens_cache_leitura?: number | null;
  tokens_cache_escrita?: number | null;
  custo_equiv_usd?: number | null;
  nota_orquestrador?: number | null;
  nota_paulo?: number | null;
  voltou_depois?: boolean;
}
/** O que a conversa aguarda de fora ou um timer agendado (esperas.rs). `fim` vazio: ainda esperando. */
export interface Espera {
  id: number; o_que: string; link?: string | null; tipico_min?: number | null;
  desde: string; fim?: "ok" | "falhou" | "sem_noticia" | "cancelado" | null; terminou_em?: string | null;
  vigiado?: boolean; status_externo?: string | null; conclusao?: string | null; detalhe?: string | null;
  tipo?: string; vence_em?: number; vez?: number; max_vezes?: number;
}
export type Relato = Pick<Trabalho, "id" | "tarefa" | "agente" | "modelo" | "estado" | "esforco" | "esforco_aplicado" | "esforco_erro"> & { texto: string; arquivos: string[] };

const ESFORCO: Record<string, string> = {
  default: "padrão", none: "nenhum", minimal: "mínimo", low: "baixo", medium: "médio", high: "alto",
  xhigh: "muito alto", extra_high: "muito alto", extra: "extra", max: "máximo", ultra: "ultra",
};
const nomeDoEsforco = (v?: string) => (v ? ESFORCO[v.toLowerCase()] ?? v : "");
function detalheEsforco(t: Pick<Trabalho, "esforco" | "esforco_aplicado" | "esforco_erro">) {
  if (t.esforco_erro) {
    const onde = t.esforco_aplicado ? `; rodou em ${nomeDoEsforco(t.esforco_aplicado)}` : "; rodou no padrão";
    return `Esforço: pedido ${nomeDoEsforco(t.esforco)} — ${t.esforco_erro}${onde}`;
  }
  if (t.esforco && t.esforco_aplicado) {
    return t.esforco.toLowerCase() === t.esforco_aplicado.toLowerCase()
      ? `Esforço: ${nomeDoEsforco(t.esforco_aplicado)}`
      : `Esforço: ${nomeDoEsforco(t.esforco_aplicado)} (pedido ${nomeDoEsforco(t.esforco)})`;
  }
  if (t.esforco) return `Esforço pedido: ${nomeDoEsforco(t.esforco)}`;
  if (t.esforco_aplicado) return `Esforço: ${nomeDoEsforco(t.esforco_aplicado)} (padrão)`;
  return "";
}

export const ativa = (t: Trabalho) => t.estado === "fila" || t.estado === "rodando" || t.estado === "esperando";
const ESTADO: Record<Trabalho["estado"], string> = { fila: "Na fila", rodando: "Trabalhando", esperando: "Esperando você", pronta: "Terminou", falhou: "Não conseguiu", parada: "Parada", interrompida: "Interrompida" };
const MOTIVOS_DA_FILA = {
  global: { nome: "limite global", detalhe: "O atelier atingiu o limite de tarefas despachadas simultâneas." },
  orquestrador: { nome: "limite do orquestrador", detalhe: "Este orquestrador atingiu o limite de tarefas simultâneas." },
  pasta: { nome: "mesma pasta", detalhe: "Outra tarefa está escrevendo na mesma pasta, em uma subpasta ou na pasta acima." },
};
const motivoDaFila = (t: Trabalho) => t.estado === "fila" && t.motivo_fila ? MOTIVOS_DA_FILA[t.motivo_fila] : undefined;
function nomeDoEstado(t: Trabalho) {
  const motivo = motivoDaFila(t);
  if (motivo) return `Na fila · ${motivo.nome}`;
  if (t.estado === "rodando" && t.vez > 1) return `${ESTADO.rodando} · ${t.vez}ª rodada`;
  return ESTADO[t.estado];
}
function dicaDoEstado(t: Trabalho) {
  const nome = nomeDoEstado(t);
  const motivo = motivoDaFila(t);
  return motivo ? `${nome}. ${motivo.detalhe}` : nome;
}
const ICONE: Record<Trabalho["estado"], React.ReactNode> = { fila: <Circle size={11} />, rodando: <Trabalhando />, esperando: <Hand size={13} />, pronta: <Check size={13} />, falhou: <X size={13} />, parada: <Square size={10} />, interrompida: <Square size={10} /> };
const Icone = ({ t }: { t: Trabalho }) => <span className="orq-trab-ic" title={dicaDoEstado(t)}>{ICONE[t.estado]}</span>;

/** A tarefa que roda passou do limite sem dar sinal (o relógio âmbar). */
export const comAlerta = (t: Trabalho) => t.estado === "rodando" && !!t.alerta;

/** Há quantos minutos ela não faz nada que conte: a hora da última atividade, e na falta dela o que o servidor mediu. */
function minutosParada(t: Trabalho, agora = Date.now()) {
  const desde = t.ultima_atividade_em ? Date.parse(t.ultima_atividade_em) : NaN;
  const seg = Number.isNaN(desde) ? t.ocioso_seg ?? 0 : (agora - desde) / 1000;
  return Math.max(1, Math.floor(seg / 60));
}
const tituloDoAlerta = (t: Trabalho) => `Sem atividade há ${minutosParada(t)} min`;
function motivoDoAlerta(t: Trabalho) {
  const min = minutosParada(t);
  if (t.ocioso_tipo === "ferramenta_em_curso") return `Ferramenta rodando há ${min} min`;
  if (t.ocioso_tipo === "texto_sem_ferramenta") return `Sem atividade há ${min} min · escreveu a resposta e o turno não fechou`;
  return `Sem atividade há ${min} min · nem texto, nem pensamento, nem ferramenta`;
}
/** Enquanto alguma tarefa tem alerta, relê o relógio de tempos em tempos para a contagem de minutos andar. */
function useRelogio(ligado: boolean) {
  const [, setAgora] = useState(0);
  useEffect(() => {
    if (!ligado) return;
    const t = window.setInterval(() => setAgora(Date.now()), 30_000);
    return () => window.clearInterval(t);
  }, [ligado]);
}

function duracao(t: Trabalho) {
  if (!t.comecou_em) return "";
  const s = ((t.terminou_em ? new Date(t.terminou_em).getTime() : Date.now()) - new Date(t.comecou_em).getTime()) / 1000;
  return s < 60 ? "menos de 1 min" : s < 3600 ? `${Math.round(s / 60)} min` : `${Math.floor(s / 3600)} h ${Math.round((s % 3600) / 60)} min`;
}

const FIM: Record<NonNullable<Espera["fim"]>, string> = { ok: "Deu certo", falhou: "Falhou", sem_noticia: "Sem notícia", cancelado: "Cancelada" };
const CLASSE_DO_FIM: Record<NonNullable<Espera["fim"]>, string> = { ok: "pronta", falhou: "falhou", sem_noticia: "interrompida", cancelado: "cancelada" };
const ICONE_DO_FIM: Record<NonNullable<Espera["fim"]>, React.ReactNode> = { ok: <Check size={12} strokeWidth={2.5} />, falhou: <X size={12} />, sem_noticia: <CircleHelp size={12} />, cancelado: <X size={12} /> };

function formatarContagemRegressiva(venceEm: number, agora: number): string {
  const seg = Math.max(0, Math.ceil((venceEm - agora) / 1000));
  if (seg <= 0) return "agora";
  if (seg < 60) return `em ${seg} s`;
  if (seg < 3600) {
    const m = Math.floor(seg / 60);
    const s = seg % 60;
    return s > 0 ? `em ${m} min ${s} s` : `em ${m} min`;
  }
  const h = Math.floor(seg / 3600);
  const m = Math.floor((seg % 3600) / 60);
  return m > 0 ? `em ${h} h ${m} min` : `em ${h} h`;
}

/** O que a conversa aguarda de fora (ou timers agendados): exibido dentro do card Tarefas (#123, #127). */
export function Esperas({ lista, solo, aoCancelarEspera }: { lista: Espera[]; solo?: boolean; aoCancelarEspera?: (id: number) => void }) {
  // tick de 1 s somente enquanto houver timer ativo visível; 20 s para esperas comuns abertas; nenhum quando tudo fechou ou oculto
  const visivel = useVisivel();
  const [agora, setAgora] = useState(() => Date.now());
  const temTimerAtivo = lista.some((e) => !e.fim && typeof e.vence_em === "number");
  const aberta = lista.some((e) => !e.fim);
  useEffect(() => {
    if (!aberta || !visivel) return;
    setAgora(Date.now());
    const t = window.setInterval(() => setAgora(Date.now()), temTimerAtivo ? 1_000 : 20_000);
    return () => window.clearInterval(t);
  }, [aberta, temTimerAtivo, visivel]);
  if (!lista.length) return null;
  return (
    <ul className={`cv-esperas${solo ? " solo" : ""}`}>
      {lista.map((e) => {
        const ehTimer = e.tipo === "timer" || typeof e.vence_em === "number";
        const timerAtivo = !e.fim && typeof e.vence_em === "number";
        const min = Math.max(0, Math.floor(((e.fim && e.terminou_em ? new Date(e.terminou_em).getTime() : agora) - new Date(e.desde).getTime()) / 60_000));
        const tempo = e.fim ? `${FIM[e.fim]} em ${min} min` : e.tipico_min ? `${min} de ~${e.tipico_min} min` : `há ${min} min`;
        const det = e.detalhe?.trim();
        const textoVigia = det
          ? (det.toLowerCase().startsWith("vigiando") || det.toLowerCase().startsWith("acompanhando") ? det : `Vigiando CI · ${det}`)
          : "Vigiando CI";
        const mostrarVez = (e.max_vezes ?? 1) > 1;
        const horaDesde = new Date(e.desde).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
        return (
          <li key={e.id} className={`cv-espera ${e.fim ? CLASSE_DO_FIM[e.fim] : "esperando"}`}>
            <span className="quem" title={ehTimer ? "Timer agendado" : "Espera"}>
              {ehTimer ? <Timer size={13} /> : <Hourglass size={13} />}
            </span>
            <span className="cv-espera-corpo">
              <span className="cv-espera-titulo-linha">
                <span className="cv-espera-titulo" title={e.o_que}>{e.o_que}</span>
                {mostrarVez && (
                  <span className="cv-espera-vez" title={`Disparo ${e.vez ?? 1} de ${e.max_vezes}`}>
                    {e.vez ?? 1}/{e.max_vezes}
                  </span>
                )}
              </span>
              <span className="cv-espera-det">
                {e.fim === "cancelado" ? (
                  "cancelada"
                ) : e.fim === "sem_noticia" ? (
                  FIM.sem_noticia
                ) : timerAtivo ? (
                  <span className="cv-espera-contagem">{formatarContagemRegressiva(e.vence_em!, agora)}</span>
                ) : (
                  tempo
                )} · desde {horaDesde}
              </span>
              {!e.fim && (e.vigiado || det) && (
                <span className="cv-espera-vigia" title={det ? `Monitoramento automático: ${det}` : "Monitoramento automático do CI"}>
                  <i className="cv-espera-ponto" aria-hidden="true" />
                  {textoVigia}
                </span>
              )}
              {!e.fim && !!e.tipico_min && <i className="orq-espera-barra"><em style={{ width: `${Math.min(100, (min / e.tipico_min) * 100)}%` }} /></i>}
            </span>
            {e.link && <button className="orq-espera-link" title={e.link} aria-label={`Abrir o link de ${e.o_que}`} onClick={() => abrir({ v: "site", url: e.link! }, true)}><ExternalLink size={12} /></button>}
            {!e.fim && aoCancelarEspera && (
              <button
                type="button"
                className="cv-espera-cancelar"
                title={ehTimer ? "Cancelar timer" : "Cancelar espera"}
                aria-label={`Cancelar ${ehTimer ? "timer" : "espera"}: ${e.o_que}`}
                onClick={() => aoCancelarEspera(e.id)}
              >
                <X size={12} />
              </button>
            )}
            <span className="marca" title={e.fim ? FIM[e.fim] : ehTimer ? "Timer ativo" : "Aguardando"}>
              {e.fim ? ICONE_DO_FIM[e.fim] : <Clock size={12} />}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

interface Chamada { evento: number; id: string; titulo: string; entrada: boolean; saida: boolean }

/** As chamadas de ferramenta de uma tarefa (ela não tem fio na tela): cada uma abre no visualizador, como na conversa. */
function Chamadas({ t }: { t: Trabalho }) {
  const conversa = useContext(IdDaConversa);
  const [aberta, setAberta] = useState(false);
  const [lista, setLista] = useState<{ conversa: number; chamadas: Chamada[] } | null>(null);
  // enquanto ela trabalha, o que faz agora muda: relê
  useEffect(() => {
    if (!aberta) return;
    fetch(`${BASE}/conversas/${conversa}/tarefas/${t.id}/ferramentas`)
      .then(async (r) => { if (!r.ok) throw new Error(`erro ${r.status}`); setLista(await r.json()); })
      .catch(falhou);
  }, [aberta, conversa, t.id, t.agora, t.estado]);
  return (
    <div className="orq-chamadas">
      <button className="orq-chamadas-cab" aria-expanded={aberta} onClick={() => setAberta(!aberta)}><ChevronDown size={12} className="cvs-seta" /> Chamadas de ferramenta{lista ? ` (${lista.chamadas.length})` : ""}</button>
      {aberta && lista && !lista.chamadas.length && <p>Nenhuma até agora.</p>}
      {aberta && lista?.chamadas.map((c) => (
        <div key={c.evento} className="orq-chamada">
          <span title={c.titulo}>{c.titulo || "ferramenta"}</span>
          {(["entrada", "saida"] as const).map((campo) => c[campo] && (
            <button key={campo} title={`Abrir ${campo === "entrada" ? "a entrada" : "o resultado"} ao lado`}
              onClick={() => abrirChamada({ conversa: lista.conversa, evento: c.evento, ferramenta: c.id, campo, titulo: c.titulo || t.tarefa })}>
              {campo === "entrada" ? "Entrada" : "Resultado"}
            </button>
          ))}
        </div>
      ))}
    </div>
  );
}

/** A avaliação rápida do Paulo numa tarefa que acabou: a nota e o "Voltou depois", sem sair do card. */
type AvaliadaLocal = { nota_paulo?: number | null; voltou_depois?: boolean };

function AvaliacaoRapida({ t, local, aoAvaliar }: { t: Trabalho; local?: AvaliadaLocal; aoAvaliar: (r: AvaliadaLocal) => void }) {
  const [feito, setFeito] = useState(false);
  return (
    <AvaliacaoPaulo
      nota={local?.nota_paulo !== undefined ? local.nota_paulo : t.nota_paulo ?? null}
      voltou={local?.voltou_depois !== undefined ? local.voltou_depois : t.voltou_depois ?? false}
      salvar={(d) => api.avaliarTarefaOrquestrador(t.id, d)}
      aoSalvar={(r) => {
        aoAvaliar({ nota_paulo: r.nota_paulo, voltou_depois: r.voltou_depois });
        if (!feito) { setFeito(true); avisar("Anotado. Isso ajuda o orquestrador a escolher melhor o modelo."); }
      }}
    />
  );
}

/** As terminadas que aparecem sem pedir. */
const TERMINADAS = 5;

interface PropsDaEquipe { lista: Trabalho[]; ciclo: Ciclo; parar: (t: Trabalho) => void; reiniciar: (t: Trabalho) => void; permitir: (t: Trabalho, opcao: string) => void; entregar: (t: Trabalho) => void }

export function Equipe({ lista, ciclo, parar, reiniciar, permitir, entregar }: PropsDaEquipe) {
  const [aberto, setAberto] = useState<number | null>(null);
  useRelogio(lista.some(comAlerta));
  const [todas, setTodas] = useState(false);
  // o que o Paulo acabou de avaliar, até o evento do núcleo chegar: recolher e reabrir o card não pode apagar as estrelas
  const [avaliadas, setAvaliadas] = useState<Record<number, AvaliadaLocal>>({});
  // como nas tarefas: quem trabalha no topo, depois a fila, e quem terminou embaixo (a última primeiro)
  const [agora, antes] = separar(lista, ciclo.tarefa);
  const andando = agora.filter((t) => t.estado === "rodando" || t.estado === "esperando");
  const terminadas = agora.filter((t) => !ativa(t)).reverse();
  const vistas = [...andando, ...agora.filter((t) => t.estado === "fila"), ...(todas ? terminadas : terminadas.slice(0, TERMINADAS))];
  if (!lista.length) return <div className="cvs-vazio">Os modelos que o orquestrador chamar aparecem aqui.</div>;
  const linha = (t: Trabalho) => {
    const esf = detalheEsforco(t);
    const seloEsforco = t.esforco_erro
      ? <span className="orq-trab-esforco aviso" title={esf}>· {nomeDoEsforco(t.esforco)} (não aplicado)</span>
      : t.esforco
        ? <span className="orq-trab-esforco" title={esf}>· {nomeDoEsforco(t.esforco_aplicado || t.esforco)}</span>
        : null;
    const uso = usoDaTarefa(t);
    return (
      <div key={t.id} className={`orq-trab ${t.estado}${aberto === t.id ? " aberto" : ""}`}>
        <button aria-expanded={aberto === t.id} onClick={() => setAberto(aberto === t.id ? null : t.id)}>
          <Selo agente={t.agente} tamanho={18} />
          <span className="orq-trab-texto"><b>{t.modelo}{seloEsforco}</b><span title={t.tarefa}>{t.tarefa}</span>{uso && <span className="orq-trab-uso" title="Tokens que o agente informou e custo equivalente na API (não é cobrança)">{uso}</span>}</span>
          {comAlerta(t) && <span className={`orq-trab-alerta ${t.alerta}`} title={tituloDoAlerta(t)}><Clock size={13} /></span>}
          <Icone t={t} />
        </button>
        {t.estado === "esperando" && t.espera && (
          <Pendente evento={t.espera.evento} tarefa={t.id}>
            <div className="orq-trab-mais">
              <p>Pede permissão: <b>{t.espera.titulo}</b></p>
              <div className="orq-trab-pede">{t.espera.opcoes.map((o) => <button key={o.id} className="btn" onClick={() => permitir(t, o.id)}>{o.nome}</button>)}</div>
            </div>
          </Pendente>
        )}
        {aberto === t.id && (
          <div className="orq-trab-mais">
            <p title={motivoDaFila(t)?.detalhe}>{[nomeDoEstado(t), duracao(t)].filter(Boolean).join(", ")}</p>
            {esf && <p className={t.esforco_erro ? "orq-trab-esforco-det aviso" : "orq-trab-esforco-det"}>{esf}</p>}
            {comAlerta(t) && <p className={`orq-trab-ocio ${t.alerta}`}>{motivoDoAlerta(t)}</p>}
            {t.estado === "rodando" && t.agora && <p className="orq-trab-agora" title={t.agora}>Agora: {t.agora}</p>}
            {t.motivo && <p>Por que ele: {t.motivo}</p>}
            {!!t.anteriores?.length && <p className="orq-trab-antes">Antes: {[...t.anteriores].reverse().join(" · ")}</p>}
            {!ativa(t) && t.resultado && <p className="orq-trab-res">{t.resultado}</p>}
            <Chamadas t={t} />
            {(t.estado === "pronta" || t.estado === "falhou") && t.tipo != null && <AvaliacaoRapida t={t} local={avaliadas[t.id]} aoAvaliar={(r) => setAvaliadas((a) => ({ ...a, [t.id]: { ...a[t.id], ...r } }))} />}
            {comAlerta(t) && t.ocioso_tipo === "texto_sem_ferramenta" && <button className="btn" title="Fecha o turno travado e manda ao orquestrador o que a tarefa já escreveu, como o relato dela" onClick={() => entregar(t)}><PackageCheck size={12} /> Entregar o que escreveu</button>}
            {ativa(t) && <button className="btn" onClick={() => parar(t)}><Square size={10} fill="currentColor" /> {t.estado === "fila" ? "Tirar da fila" : "Parar"}</button>}
            {ativa(t) && t.estado !== "fila" && <button className="btn" onClick={() => reiniciar(t)}><RotateCw size={11} /> Reiniciar sessão</button>}
          </div>
        )}
      </div>
    );
  };
  const resumo = resumirCicloTrabalhos(agora);
  return (
    <>
      {resumo && <div className="orq-ciclo" title="Tokens (entrada + saída) e custo equivalente na API do ciclo atual; não é cobrança">{resumo.texto}</div>}
      {vistas.map(linha)}
      {terminadas.length > TERMINADAS && <button className="orq-trab-todas" onClick={() => setTodas(!todas)}>{todas ? "Mostrar menos" : `Mostrar mais ${terminadas.length - TERMINADAS}`}</button>}
      <GrupoRecolhido titulo="Do ciclo anterior" n={antes.length}>
        {[...antes].reverse().map(linha)}
      </GrupoRecolhido>
    </>
  );
}

/** Quem faz o quê agora, numa linha: a mesma conta da faixa e do card Orquestração. `orq`: itens da lista em que o
 *  orquestrador está trabalhando neste turno. */
export function contaDaEquipe(lista: Trabalho[], orq: number) {
  const n = (e: Trabalho["estado"]) => lista.filter((t) => t.estado === e).length;
  const rodando = n("rodando"), pede = n("esperando"), fila = n("fila");
  const semResposta = lista.filter(comAlerta).length;
  const partes = [
    pede && `${pede} esperando você`,
    rodando && `${rodando} ${orq ? "com a equipe" : "trabalhando"}`,
    semResposta && `${semResposta} sem resposta`,
    orq && `${orq} com o orquestrador`,
    fila && `${fila} na fila`,
  ].filter(Boolean);
  return partes.join(", ");
}

/** A equipe em cima da caixa de escrever (janela estreita, sem a barra da direita): uma linha, que abre. */
export function FaixaEquipe(p: PropsDaEquipe & { orq: number }) {
  const [aberta, setAberta] = useState(false);
  const espera = p.lista.some((t) => t.estado === "esperando");
  useRelogio(p.lista.some(comAlerta)); // a contagem de minutos do "sem resposta" anda sozinha
  // a faixa é da equipe: o orquestrador sozinho e as esperas já aparecem em Tarefas
  if (!p.lista.some(ativa)) return null;
  const trabalha = p.orq > 0 || p.lista.some((t) => t.estado === "rodando");
  return (
    <div className="orq-faixa">
      <button aria-expanded={aberta || espera} onClick={() => setAberta(!aberta)}>{trabalha ? <Pontinhos /> : espera ? <Clock size={13} /> : <Circle size={11} />} {contaDaEquipe(p.lista, p.orq)} <ChevronDown size={13} className="cvs-seta" /></button>
      {(aberta || espera) && <div className="orq-faixa-lista"><Equipe {...p} /></div>}
    </div>
  );
}

/** Os relatos que voltaram, no meio da conversa: recolhidos, porque quem os lê é o orquestrador. */
export function Retorno({ tarefas, texto, hora, verArquivo }: { tarefas: Relato[]; texto: (t: string) => React.ReactNode; hora: React.ReactNode; verArquivo: (tarefa: number, caminho: string) => void }) {
  const [aberta, setAberta] = useState<number | null>(null);
  return (
    <div className="orq-retorno">
      {tarefas.map((t, i) => (
        <div key={i} className={`orq-trab ${t.estado}${aberta === i ? " aberto" : ""}`}>
          <button aria-expanded={aberta === i} onClick={() => setAberta(aberta === i ? null : i)}>
            <span className="orq-trab-ic">{ICONE[t.estado]}</span>
            <Selo agente={t.agente} tamanho={16} />
            <span className="orq-trab-texto"><span><b>{t.modelo}</b> {t.estado === "pronta" ? "terminou" : t.estado === "parada" ? "parou" : "não conseguiu"}: {t.tarefa}</span></span>
            {i === tarefas.length - 1 && hora}
            <ChevronDown size={13} className="cvs-seta" />
          </button>
          {aberta === i && (
            <div className="orq-retorno-corpo">
              {t.esforco_erro && <p className="orq-trab-esforco-det aviso">{detalheEsforco(t)}</p>}
              {t.texto ? texto(t.texto) : <p>Não disse nada.</p>}
              {t.arquivos.length > 0 && <ul>{t.arquivos.map((a) => <li key={a}><button title={`${a}\nVer o que mudou`} onClick={() => verArquivo(t.id, a)}>{a}</button></li>)}</ul>}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}
