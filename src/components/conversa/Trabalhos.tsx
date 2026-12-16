// A equipe do orquestrador, na barra ao lado do chat: quem está trabalhando, em quê e o que faz agora. Não é um lugar
// para conversar: quem fala com a equipe é o orquestrador, e o Paulo fala com ele. `Retorno`: o relato de uma tarefa no fio.
import { useState } from "react";
import { Check, ChevronDown, Clock, Hand, Square, X } from "lucide-react";
import { Pontinhos, Selo, Trabalhando } from "./agentes";
import "./orquestrador.css";

export interface Trabalho {
  id: number; tarefa: string; agente: string; modelo: string;
  estado: "fila" | "rodando" | "esperando" | "pronta" | "falhou" | "parada" | "interrompida";
  /** quantas vezes já foi pedida: mais de uma, está refazendo */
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
}
export type Relato = Pick<Trabalho, "id" | "tarefa" | "agente" | "modelo" | "estado"> & { texto: string; arquivos: string[] };

export const ativa = (t: Trabalho) => t.estado === "fila" || t.estado === "rodando" || t.estado === "esperando";
const ESTADO: Record<Trabalho["estado"], string> = { fila: "Na fila", rodando: "Trabalhando", esperando: "Esperando você", pronta: "Terminou", falhou: "Não conseguiu", parada: "Parada", interrompida: "Interrompida" };
const nomeDoEstado = (t: Trabalho) => (t.estado === "rodando" && t.vez > 1 ? "Refazendo" : ESTADO[t.estado]);
const ICONE: Record<Trabalho["estado"], React.ReactNode> = { fila: <Clock size={13} />, rodando: <Trabalhando />, esperando: <Hand size={13} />, pronta: <Check size={13} />, falhou: <X size={13} />, parada: <Square size={10} />, interrompida: <Square size={10} /> };
const Icone = ({ t }: { t: Trabalho }) => <span className="orq-trab-ic" title={nomeDoEstado(t)}>{ICONE[t.estado]}</span>;

function duracao(t: Trabalho) {
  if (!t.comecou_em) return "";
  const s = ((t.terminou_em ? new Date(t.terminou_em).getTime() : Date.now()) - new Date(t.comecou_em).getTime()) / 1000;
  return s < 60 ? "menos de 1 min" : s < 3600 ? `${Math.round(s / 60)} min` : `${Math.floor(s / 3600)} h ${Math.round((s % 3600) / 60)} min`;
}

/** As terminadas que aparecem sem pedir. */
const TERMINADAS = 5;

export function Equipe({ lista, parar, permitir }: { lista: Trabalho[]; parar: (t: Trabalho) => void; permitir: (t: Trabalho, opcao: string) => void }) {
  const [aberto, setAberto] = useState<number | null>(null);
  const [todas, setTodas] = useState(false);
  // como nas tarefas: quem trabalha no topo, depois a fila, e quem terminou embaixo (a última primeiro)
  const andando = lista.filter((t) => t.estado === "rodando" || t.estado === "esperando");
  const terminadas = lista.filter((t) => !ativa(t)).reverse();
  const vistas = [...andando, ...lista.filter((t) => t.estado === "fila"), ...(todas ? terminadas : terminadas.slice(0, TERMINADAS))];
  if (!lista.length) return <div className="cvs-vazio">Os modelos que o orquestrador chamar aparecem aqui.</div>;
  return (
    <>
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
              {!ativa(t) && t.resultado && <p className="orq-trab-res">{t.resultado}</p>}
              {ativa(t) && <button className="btn" onClick={() => parar(t)}><Square size={10} fill="currentColor" /> {t.estado === "fila" ? "Tirar da fila" : "Parar"}</button>}
            </div>
          )}
        </div>
      ))}
      {terminadas.length > TERMINADAS && <button className="orq-trab-todas" onClick={() => setTodas(!todas)}>{todas ? "Mostrar menos" : `Mostrar mais ${terminadas.length - TERMINADAS}`}</button>}
    </>
  );
}

/** A equipe em cima da caixa de escrever (janela estreita, sem a barra da direita): uma linha, que abre. */
export function FaixaEquipe(p: { lista: Trabalho[]; parar: (t: Trabalho) => void; permitir: (t: Trabalho, opcao: string) => void }) {
  const [aberta, setAberta] = useState(false);
  const n = p.lista.filter(ativa).length, espera = p.lista.some((t) => t.estado === "esperando");
  if (!n) return null;
  return (
    <div className="orq-faixa">
      <button aria-expanded={aberta || espera} onClick={() => setAberta(!aberta)}><Pontinhos /> {n} {n === 1 ? "tarefa com a equipe" : "tarefas com a equipe"} <ChevronDown size={13} className="cvs-seta" /></button>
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
