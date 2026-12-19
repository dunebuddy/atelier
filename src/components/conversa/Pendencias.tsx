// O que espera por você na conversa (perguntas, formulários, permissões, pedidos da equipe): o indicador no cabeçalho,
// que leva de uma a outra no chat, e o "Ignorar" de cada uma. Quem diz o que está esperando é o núcleo (pendencias.rs).
import { createContext, useContext, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { ChevronLeft, ChevronRight, EyeOff, Hand, ListX } from "lucide-react";
import { camposDe } from "./Formulario";

export interface Pendencia { tipo: "pergunta" | "formulario" | "permissao" | "mcp_login" | "equipe"; evento: number; tarefa?: number; ignorada: boolean }

const chaveDe = (evento: number, tarefa?: number) => (tarefa == null ? String(evento) : `${tarefa}:${evento}`);

/** O balão (conversa.css) e o que o leitor de tela lê: o mesmo texto. */
const dica = (texto: string) => ({ "data-dica": texto, "aria-label": texto });

/** Do que se trata, em uma linha, para o balão do indicador. */
export function resumoDe(
  p: Pendencia,
  e?: { spec?: Record<string, unknown>; mensagem?: string; esquema?: unknown; url?: string; titulo?: string; servidor?: string; estado?: string },
  t?: { modelo: string; espera?: { titulo: string } | null },
) {
  const campo = p.tipo === "formulario" ? camposDe(e?.esquema)[0] : undefined;
  // as mensagens genéricas dos adaptadores não dizem nada: vale o que o primeiro campo pergunta
  const generica = !e?.mensagem || /^(Please answer|Codex needs your input|The agent has a question)/i.test(e.mensagem);
  const texto = p.tipo === "equipe" ? `${t?.modelo ?? "alguém da equipe"} pede permissão: ${t?.espera?.titulo ?? ""}`
    : p.tipo === "pergunta" ? String(e?.spec?.pergunta ?? "pergunta")
    : p.tipo === "permissao" ? `permissão: ${e?.titulo ?? ""}`
    : p.tipo === "mcp_login" ? (e?.estado === "falhou" ? `o login no MCP ${e.servidor} não deu certo`
      : e?.estado === "venceu" ? `o pedido de login do MCP ${e.servidor} venceu` : `entrar no MCP ${e?.servidor ?? ""}`)
    : (generica ? campo?.descricao || campo?.titulo : e?.mensagem) || e?.url || "pergunta do agente";
  const linha = texto.replace(/\s+/g, " ").trim();
  return linha.length > 90 ? `${linha.slice(0, 89)}…` : linha;
}

export const PendenciasDaConversa = createContext<{ lista: Pendencia[]; ignorar: (p: Pendencia) => void }>({ lista: [], ignorar: () => {} });

/** Em volta do cartão que pede resposta: o alvo do indicador, o "Ignorar" (no canto superior direito do cartão, ao passar o mouse) e a marca de ignorada. O invólucro é sempre
 *  o mesmo, para o cartão não remontar (e perder o que você já digitou) quando a situação muda. */
export function Pendente({ evento, tarefa, ignorada, children }: { evento: number; tarefa?: number; ignorada?: boolean; children: ReactNode }) {
  const { lista, ignorar } = useContext(PendenciasDaConversa);
  const p = lista.find((x) => x.evento === evento && x.tarefa === tarefa);
  const fora = ignorada || !!p?.ignorada;
  return (
    <div className={`cv-pend${fora ? " ignorada" : ""}`} data-pend={chaveDe(evento, tarefa)}>
      {children}
      {fora ? <span className="cv-pend-ignorada" tabIndex={0} title="Ignorada: não conta como pendência"><EyeOff size={12} /> <span>Ignorada</span></span>
        : p && <button type="button" className="cv-pend-ignorar" title="Ignorar pendência" onClick={() => ignorar(p)}><EyeOff size={12} /> <span>Ignorar</span></button>}
    </div>
  );
}

/** A navegação: em qual você está, ir a outra, e passar à próxima quando a atual sai (respondida ou ignorada). */
export function usePendencias(todas: Pendencia[], raiz: RefObject<HTMLElement | null>, antesDeRolar: (p: Pendencia) => void) {
  const ativas = useMemo(() => todas.filter((p) => !p.ignorada), [todas]);
  // só depois que você usa o indicador
  const [atual, setAtual] = useState<string | null>(null);
  const lugar = useRef(0);
  const k = atual == null ? -1 : ativas.findIndex((p) => chaveDe(p.evento, p.tarefa) === atual);
  const ir = (n: number) => {
    const p = ativas[(n + ativas.length) % ativas.length];
    if (!p) return;
    const chave = chaveDe(p.evento, p.tarefa);
    setAtual(chave);
    antesDeRolar(p);
    // o card da equipe pode estar numa seção que acabou de abrir
    window.setTimeout(() => {
      const el = raiz.current?.querySelector<HTMLElement>(`[data-pend="${chave}"]`);
      if (!el) return;
      // num salto só: rolando aos poucos, os primeiros pixels ainda contam como "no fim", e a conversa voltava para lá
      el.scrollIntoView({ behavior: "instant", block: el.offsetHeight > (raiz.current?.offsetHeight ?? 0) * 0.6 ? "start" : "center" });
      raiz.current?.querySelectorAll(".cv-pend-destaque").forEach((x) => x.classList.remove("cv-pend-destaque"));
      void el.offsetWidth;
      el.classList.add("cv-pend-destaque");
    }, 30);
  };
  useEffect(() => {
    if (atual == null) return;
    if (k >= 0) lugar.current = k;
    else if (ativas.length) ir(lugar.current % ativas.length);
    else setAtual(null);
  }, [ativas, atual]); // eslint-disable-line react-hooks/exhaustive-deps
  return { ativas, k, ir };
}

/** No cabeçalho da conversa: quantas esperam você, só com ícones (o resto está nos balões). Sem nenhuma, não aparece. */
export function Indicador({ nav, resumir, ignorar, ignorarTodas }: {
  nav: ReturnType<typeof usePendencias>; resumir: (p: Pendencia) => string; ignorar: (p: Pendencia) => void; ignorarTodas: () => void;
}) {
  const { ativas, k, ir } = nav;
  const n = ativas.length;
  // "Ignorar todas" pede um segundo clique no próprio botão; sem ele, ou se a conta mudar, volta atrás
  const [confirmando, setConfirmando] = useState(false);
  useEffect(() => setConfirmando(false), [n]);
  useEffect(() => {
    if (!confirmando) return;
    const t = window.setTimeout(() => setConfirmando(false), 4000);
    return () => window.clearTimeout(t);
  }, [confirmando]);
  if (!n) return null;
  // a atual; antes do primeiro clique, a que ele vai mostrar
  const i = Math.max(k, 0);
  const conta = `${n > 1 ? `${i + 1} de ${n}` : "1"} esperando você: ${resumir(ativas[i])}`;
  return (
    <div className="cv-pend-ind" role="group" aria-label="Esperando você">
      <button className="cv-pend-conta" onClick={() => ir(i)} {...dica(conta)}>
        <Hand size={15} /><span className="cv-pend-selo" aria-hidden>{n}</span>
      </button>
      {n > 1 && <>
        <button onClick={() => ir(k < 0 ? n - 1 : k - 1)} {...dica("Anterior")}><ChevronLeft size={14} /></button>
        <button onClick={() => ir(k + 1)} {...dica("Próxima")}><ChevronRight size={14} /></button>
      </>}
      {k >= 0 && <button onClick={() => ignorar(ativas[k])} {...dica("Ignorar esta")}><EyeOff size={14} /></button>}
      {k >= 0 && n > 1 && <button className={confirmando ? "confirmando" : undefined} onClick={() => { setConfirmando(!confirmando); if (confirmando) ignorarTodas(); }}
        {...dica(confirmando ? `Clique de novo para ignorar as ${n}` : "Ignorar todas")}><ListX size={14} /></button>}
    </div>
  );
}
