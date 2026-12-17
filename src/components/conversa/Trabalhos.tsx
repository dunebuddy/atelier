// A equipe do orquestrador, na barra ao lado do chat: quem está trabalhando, em quê e o que faz agora. Não é um lugar
// para conversar: quem fala com a equipe é o orquestrador, e o Paulo fala com ele. `Retorno`: o relato de uma tarefa no fio.
import { useEffect, useState } from "react";
import { Check, ChevronDown, Circle, CircleHelp, Clock, ExternalLink, Hand, Hourglass, RotateCw, Square, X } from "lucide-react";
import { abrir } from "../../ui";
import { Pontinhos, Selo, Trabalhando } from "./agentes";
import "./orquestrador.css";

export interface Trabalho {
  id: number; tarefa: string; agente: string; modelo: string;
  estado: "fila" | "rodando" | "esperando" | "pronta" | "falhou" | "parada" | "interrompida";
  /** quantas vezes o trabalho do título de agora já foi pedido: mais de uma, está refazendo */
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
}
/** O que o orquestrador aguarda de fora (esperas.rs). `fim` vazio: ainda esperando. */
export interface Espera {
  id: number; o_que: string; link?: string | null; tipico_min?: number | null;
  desde: string; fim?: "ok" | "falhou" | "sem_noticia" | null; terminou_em?: string | null;
}
export type Relato = Pick<Trabalho, "id" | "tarefa" | "agente" | "modelo" | "estado"> & { texto: string; arquivos: string[] };

export const ativa = (t: Trabalho) => t.estado === "fila" || t.estado === "rodando" || t.estado === "esperando";
const ESTADO: Record<Trabalho["estado"], string> = { fila: "Na fila", rodando: "Trabalhando", esperando: "Esperando você", pronta: "Terminou", falhou: "Não conseguiu", parada: "Parada", interrompida: "Interrompida" };
const nomeDoEstado = (t: Trabalho) => (t.estado === "rodando" && t.vez > 1 ? "Refazendo" : ESTADO[t.estado]);
const ICONE: Record<Trabalho["estado"], React.ReactNode> = { fila: <Circle size={11} />, rodando: <Trabalhando />, esperando: <Hand size={13} />, pronta: <Check size={13} />, falhou: <X size={13} />, parada: <Square size={10} />, interrompida: <Square size={10} /> };
const Icone = ({ t }: { t: Trabalho }) => <span className="orq-trab-ic" title={nomeDoEstado(t)}>{ICONE[t.estado]}</span>;

function duracao(t: Trabalho) {
  if (!t.comecou_em) return "";
  const s = ((t.terminou_em ? new Date(t.terminou_em).getTime() : Date.now()) - new Date(t.comecou_em).getTime()) / 1000;
  return s < 60 ? "menos de 1 min" : s < 3600 ? `${Math.round(s / 60)} min` : `${Math.floor(s / 3600)} h ${Math.round((s % 3600) / 60)} min`;
}

const FIM = { ok: "Deu certo", falhou: "Falhou", sem_noticia: "Sem notícia" };
const CLASSE_DO_FIM = { ok: "pronta", falhou: "falhou", sem_noticia: "interrompida" };
const ICONE_DO_FIM = { ok: <Check size={13} />, falhou: <X size={13} />, sem_noticia: <CircleHelp size={13} /> };

function Esperas({ lista }: { lista: Espera[] }) {
  // o tempo passado anda sozinho
  const [, setAgora] = useState(0);
  const aberta = lista.some((e) => !e.fim);
  useEffect(() => {
    if (!aberta) return;
    const t = window.setInterval(() => setAgora(Date.now()), 20_000);
    return () => window.clearInterval(t);
  }, [aberta]);
  return (
    <>
      {lista.map((e) => {
        const min = Math.max(0, Math.floor(((e.fim && e.terminou_em ? new Date(e.terminou_em).getTime() : Date.now()) - new Date(e.desde).getTime()) / 60_000));
        const tempo = e.fim ? `${FIM[e.fim]} em ${min} min` : e.tipico_min ? `${min} de ~${e.tipico_min} min` : `há ${min} min`;
        return (
          <div key={e.id} className={`orq-trab orq-espera ${e.fim ? CLASSE_DO_FIM[e.fim] : "esperando"}`}>
            <div>
              <span className="orq-trab-ic">{e.fim ? ICONE_DO_FIM[e.fim] : <Hourglass size={13} />}</span>
              <span className="orq-trab-texto">
                <b title={e.o_que}>{e.o_que}</b>
                <span>{e.fim === "sem_noticia" ? FIM.sem_noticia : tempo} · desde {new Date(e.desde).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" })}</span>
              </span>
              {e.link && <button className="orq-espera-link" title={e.link} aria-label={`Abrir o link de ${e.o_que}`} onClick={() => abrir({ v: "site", url: e.link! }, true)}><ExternalLink size={13} /></button>}
            </div>
            {!e.fim && !!e.tipico_min && <i className="orq-espera-barra"><em style={{ width: `${Math.min(100, (min / e.tipico_min) * 100)}%` }} /></i>}
          </div>
        );
      })}
    </>
  );
}

/** As terminadas que aparecem sem pedir. */
const TERMINADAS = 5;

interface PropsDaEquipe { lista: Trabalho[]; esperas: Espera[]; parar: (t: Trabalho) => void; reiniciar: (t: Trabalho) => void; permitir: (t: Trabalho, opcao: string) => void }

export function Equipe({ lista, esperas, parar, reiniciar, permitir }: PropsDaEquipe) {
  const [aberto, setAberto] = useState<number | null>(null);
  const [todas, setTodas] = useState(false);
  // como nas tarefas: quem trabalha no topo, depois a fila, e quem terminou embaixo (a última primeiro)
  const andando = lista.filter((t) => t.estado === "rodando" || t.estado === "esperando");
  const terminadas = lista.filter((t) => !ativa(t)).reverse();
  const vistas = [...andando, ...lista.filter((t) => t.estado === "fila"), ...(todas ? terminadas : terminadas.slice(0, TERMINADAS))];
  if (!lista.length && !esperas.length) return <div className="cvs-vazio">Os modelos que o orquestrador chamar aparecem aqui.</div>;
  return (
    <>
      <Esperas lista={esperas} />
      {vistas.map((t) => (
        <div key={t.id} className={`orq-trab ${t.estado}${t.vez > 1 ? " refazendo" : ""}${aberto === t.id ? " aberto" : ""}`}>
          <button aria-expanded={aberto === t.id} onClick={() => setAberto(aberto === t.id ? null : t.id)}>
            <Selo agente={t.agente} tamanho={18} />
            <span className="orq-trab-texto"><b>{t.modelo}</b><span title={t.tarefa}>{t.tarefa}</span></span>
            <Icone t={t} />
          </button>
          {t.estado === "esperando" && t.espera && (
            <div className="orq-trab-mais">
              <p>Pede permissão: <b>{t.espera.titulo}</b></p>
              <div className="orq-trab-pede">{t.espera.opcoes.map((o) => <button key={o.id} className="btn" onClick={() => permitir(t, o.id)}>{o.nome}</button>)}</div>
            </div>
          )}
          {aberto === t.id && (
            <div className="orq-trab-mais">
              <p>{[nomeDoEstado(t), duracao(t)].filter(Boolean).join(", ")}</p>
              {t.estado === "rodando" && t.agora && <p className="orq-trab-agora" title={t.agora}>Agora: {t.agora}</p>}
              {t.motivo && <p>Por que ele: {t.motivo}</p>}
              {!!t.anteriores?.length && <p className="orq-trab-antes">Antes: {[...t.anteriores].reverse().join(" · ")}</p>}
              {!ativa(t) && t.resultado && <p className="orq-trab-res">{t.resultado}</p>}
              {ativa(t) && <button className="btn" onClick={() => parar(t)}><Square size={10} fill="currentColor" /> {t.estado === "fila" ? "Tirar da fila" : "Parar"}</button>}
              {ativa(t) && t.estado !== "fila" && <button className="btn" onClick={() => reiniciar(t)}><RotateCw size={11} /> Reiniciar sessão</button>}
            </div>
          )}
        </div>
      ))}
      {terminadas.length > TERMINADAS && <button className="orq-trab-todas" onClick={() => setTodas(!todas)}>{todas ? "Mostrar menos" : `Mostrar mais ${terminadas.length - TERMINADAS}`}</button>}
    </>
  );
}

/** Quem faz o quê agora, numa linha: a mesma conta da faixa e do card Orquestração. `orq`: itens da lista em que o
 *  orquestrador está trabalhando neste turno. */
export function contaDaEquipe(lista: Trabalho[], esperas: Espera[], orq: number) {
  const n = (e: Trabalho["estado"]) => lista.filter((t) => t.estado === e).length;
  const rodando = n("rodando"), pede = n("esperando"), fila = n("fila");
  const abertas = esperas.filter((e) => !e.fim);
  const partes = [
    pede && `${pede} esperando você`,
    rodando && `${rodando} ${orq ? "com a equipe" : "trabalhando"}`,
    orq && `${orq} com o orquestrador`,
    fila && `${fila} na fila`,
  ].filter(Boolean);
  if (!rodando && !orq && !pede && abertas.length) partes.push(`aguardando ${abertas[0].o_que}${abertas.length > 1 ? ` e mais ${abertas.length - 1}` : ""}`);
  return partes.join(", ");
}

/** A equipe em cima da caixa de escrever (janela estreita, sem a barra da direita): uma linha, que abre. */
export function FaixaEquipe(p: PropsDaEquipe & { orq: number }) {
  const [aberta, setAberta] = useState(false);
  const espera = p.lista.some((t) => t.estado === "esperando");
  // a faixa é da equipe e das esperas: o orquestrador sozinho já aparece na lista de tarefas
  if (!p.lista.some(ativa) && !p.esperas.some((e) => !e.fim)) return null;
  const trabalha = p.orq > 0 || p.lista.some((t) => t.estado === "rodando");
  const parada = p.esperas.some((e) => !e.fim) || espera;
  return (
    <div className="orq-faixa">
      <button aria-expanded={aberta || espera} onClick={() => setAberta(!aberta)}>{trabalha ? <Pontinhos /> : parada ? <Clock size={13} /> : <Circle size={11} />} {contaDaEquipe(p.lista, p.esperas, p.orq)} <ChevronDown size={13} className="cvs-seta" /></button>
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
              {t.texto ? texto(t.texto) : <p>Não disse nada.</p>}
              {t.arquivos.length > 0 && <ul>{t.arquivos.map((a) => <li key={a}><button title={`${a}\nVer o que mudou`} onClick={() => verArquivo(t.id, a)}>{a}</button></li>)}</ul>}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}
