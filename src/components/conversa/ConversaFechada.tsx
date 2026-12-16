// Fechou a aba de uma conversa com o agente ocupado: pergunta se é para deixar terminar ou encerrar já. Quem percebe é o
// núcleo (nenhuma tela com a conversa aberta), então vale para qualquer jeito de fechar.
import { Loader2, MessageCircleQuestion, X } from "lucide-react";
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { notificar } from "../../notificacoes";
import { abrir, falhou } from "../../ui";
import { type AgenteId, nomeDo } from "./agentes";
import { apiConversa } from "./Conversa";

export interface Fechada { conversa: number; titulo: string; agente: AgenteId; estado: "trabalhando" | "esperando" | "segundo_plano" | "terminou" | "perguntou" | "aberta" }

export function ConversasFechadas() {
  const [lista, setLista] = useState<Fechada[]>([]);
  useEffect(() => {
    const f = (e: Event) => {
      const d = (e as CustomEvent<Fechada>).detail;
      const saiu = d.estado === "terminou" || d.estado === "perguntou";
      const acabou = saiu || d.estado === "aberta";
      setLista((l) => {
        const i = l.findIndex((x) => x.conversa === d.conversa);
        if (acabou) return l.filter((x) => x.conversa !== d.conversa);
        return i < 0 ? [...l, d] : l.map((x, k) => (k === i ? d : x));
      });
      if (saiu) {
        notificar({ msg: d.estado === "perguntou" ? `${nomeDo(d.agente)} deixou uma pergunta para você.` : `${nomeDo(d.agente)} terminou e saiu da memória.`, nivel: d.estado === "perguntou" ? "aviso" : "info", assunto: "agente", de: d.titulo || "Conversa", rota: { v: "conversa", id: d.conversa } });
      }
    };
    window.addEventListener("atelier:conversa-fechada", f);
    return () => window.removeEventListener("atelier:conversa-fechada", f);
  }, []);
  const pilha = document.getElementById("pilha-avisos");
  if (!pilha || !lista.length) return null;
  const tirar = (id: number) => setLista((l) => l.filter((x) => x.conversa !== id));
  return createPortal(lista.map((c) => {
    const nome = nomeDo(c.agente), espera = c.estado === "esperando";
    const voltar = () => { tirar(c.conversa); abrir({ v: "conversa", id: c.conversa }, true); };
    return (
      <div key={c.conversa} className="cartao-aviso" role="dialog" aria-label="Conversa fechada com o agente ocupado">
        <div className="ca-cabeca">
          {espera ? <MessageCircleQuestion size={16} className="ca-icone" /> : <Loader2 size={16} className="ca-icone cv-gira" />}
          <span className="ca-titulo">{espera ? `${nome} está esperando você` : `${nome} ainda está trabalhando`}</span>
          <button className="btn-icone" title={espera ? "Fechar o aviso" : "Fechar o aviso (ele termina e sai sozinho)"} onClick={() => tirar(c.conversa)}><X size={14} /></button>
        </div>
        <div className="ca-texto">
          Você fechou “{c.titulo || "Conversa"}”. {espera
            ? "Ele parou numa pergunta e fica na memória até você responder."
            : c.estado === "segundo_plano"
              ? "Ele deixou algo rodando em segundo plano. Se esperar, ele termina e sai da memória sozinho."
              : "Se deixar, ele termina, guarda a resposta e sai da memória sozinho."}
        </div>
        <div className="ca-acoes">
          <button className="btn" onClick={() => { tirar(c.conversa); apiConversa.encerrar(c.conversa).catch(falhou); }}>Encerrar agora</button>
          {espera ? <button className="btn primario" onClick={voltar}>Abrir a conversa</button>
            : <button className="btn primario" onClick={() => tirar(c.conversa)}>Deixar terminar</button>}
        </div>
      </div>
    );
  }), pilha);
}
