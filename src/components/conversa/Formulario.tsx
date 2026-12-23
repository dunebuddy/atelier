// As perguntas que o agente faz ao Paulo, desenhadas com o passo a passo (componentes/Perguntas.tsx):
// - `Pergunta`: a ferramenta `perguntar` do atelier (uma, ou várias de uma vez);
// - `Formulario`: as perguntas nativas dos agentes (`elicitation/create` do ACP: o AskUserQuestion do Claude Code, o
//   request_user_input do Codex, o ask_user do Antigravity) e os pedidos dos servidores MCP deles. O esquema é o do
//   MCP: texto, número, sim/não, escolha (enum/oneOf) e escolha múltipla (array). A resposta volta como `accept`
//   (com os valores), `decline` (recusou) ou `cancel`.
import { useState } from "react";
import { Check, ChevronRight, ExternalLink, EyeOff } from "lucide-react";
import { abrirNoNavegador } from "../../api";
import { AGENTES, AgenteId } from "./agentes";
import { normalizarOpcoesPergunta } from "./normalizarPergunta";
import { Perguntas, type Dada, type DadosPergunta } from "./componentes/Perguntas";

const nomeAgente = (a?: string) => (a && a in AGENTES ? AGENTES[a as AgenteId].nome : "O agente");

// ---------- a ferramenta `perguntar` ----------

interface Simples { pergunta: string; detalhe?: string | null; opcoes?: unknown[] | null; opcoes_descricoes?: (string | null)[] | null; multipla?: boolean; livre?: boolean; opcional?: boolean }

const dePergunta = (s: Simples, i: number): DadosPergunta => {
  const opcoes = normalizarOpcoesPergunta(s.opcoes, s.opcoes_descricoes);
  return {
    id: String(i), pergunta: s.pergunta, detalhe: s.detalhe ?? undefined, opcional: !!s.opcional,
    tipo: !opcoes.length ? "texto" : s.multipla ? "multipla" : "unica",
    opcoes, livre: opcoes.length > 0,
  };
};

const opcoesRecolhidas = (p: Simples) => normalizarOpcoesPergunta(p.opcoes, p.opcoes_descricoes);

export function Pergunta({ e, i, mandar }: {
  e: { agente?: string; spec?: Record<string, unknown>; resposta?: unknown }; i: number; mandar: (d: Record<string, unknown>) => void;
}) {
  const s = (e.spec ?? {}) as unknown as Simples & { perguntas?: Simples[] };
  const varias = s.perguntas?.length ? s.perguntas : null;
  const perguntas = (varias ?? [s]).map(dePergunta);
  const r = e.resposta;
  const rObj = r != null && typeof r === "object" && !Array.isArray(r) ? (r as { respostas?: unknown; observacoes?: unknown }) : null;
  const respondidas = r == null ? undefined
    : varias ? (Array.isArray(r) ? r.map(String) : Array.isArray(rObj?.respostas) ? rObj.respostas.map(String) : [String(r)])
    : [Array.isArray(r) ? r.join(", ") : String(r)];
  const observacoesRespondidas = typeof rObj?.observacoes === "string" && rObj.observacoes.trim() ? rObj.observacoes : undefined;
  const responder = (dadas: Dada[], observacoes?: string) => {
    const [d] = dadas;
    const obs = observacoes?.trim();
    const valor = varias
      ? (obs ? { respostas: dadas.map((x) => x.texto), observacoes: obs } : dadas.map((x) => x.texto))
      : s.multipla && perguntas[0].opcoes?.length ? [...d.marcadas, ...(d.escrito.trim() ? [d.escrito.trim()] : [])] : d.texto;
    mandar({ op: "responder", evento: i, valor });
  };
  return <div className="cv-componente"><Perguntas quem={nomeAgente(e.agente)} perguntas={perguntas} respondidas={respondidas} observacoes={observacoesRespondidas} comObservacoes comDiscutir aoEnviar={responder} /></div>;
}

/** A pergunta que o agente recolheu (`dispensada`: a fala do Paulo já a respondeu ou a superou): uma faixa de uma linha,
 *  que abre para reler a pergunta e as opções, sem botão de responder. */
export function PerguntaRecolhida({ e }: { e: { spec?: Record<string, unknown>; dispensada_motivo?: string } }) {
  const [aberta, setAberta] = useState(false);
  const s = (e.spec ?? {}) as unknown as Simples & { perguntas?: Simples[] };
  const lista = s.perguntas?.length ? s.perguntas : [s];
  const resumo = (lista[0]?.pergunta ?? "").replace(/\s+/g, " ").trim() + (lista.length > 1 ? ` (+${lista.length - 1})` : "");
  const motivo = e.dispensada_motivo?.trim() || "Superada";
  return (
    <div className={`cv-componente cv-perg-recolhida${aberta ? " aberta" : ""}`}>
      <button type="button" className="cv-perg-recolhida-cab" aria-expanded={aberta} onClick={() => setAberta(!aberta)} title={aberta ? "Recolher" : "Reler a pergunta"}>
        <EyeOff size={13} className="cv-perg-recolhida-icone" aria-hidden />
        <span className="cv-perg-recolhida-resumo">{resumo}</span>
        <span className="cv-perg-recolhida-motivo">· {motivo}</span>
        <ChevronRight size={13} className="cv-perg-recolhida-seta" aria-hidden />
      </button>
      {aberta && (
        <div className="cv-perg-recolhida-corpo">
          {lista.map((p, k) => (
            <div key={k} className="cv-perg-recolhida-item">
              <div className="cv-perg-recolhida-texto">{p.pergunta}</div>
              {p.detalhe && <div className="cv-perg-recolhida-detalhe">{p.detalhe}</div>}
              {opcoesRecolhidas(p).length > 0 && <ul className="cv-perg-recolhida-opcoes">{opcoesRecolhidas(p).map((o) => <li key={o.valor}>{o.titulo}{o.descricao && <span className="cv-perg-recolhida-opcao-desc"> — {o.descricao}</span>}</li>)}</ul>}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

// ---------- as perguntas nativas ----------

interface Opcao { valor: string; titulo: string; descricao?: string }
interface Campo {
  id: string; titulo: string; descricao?: string; obrigatorio: boolean; secreto?: boolean;
  tipo: "escolha" | "multipla" | "sim_nao" | "texto" | "numero";
  /** campo de "outra resposta / observação" de outra pergunta (Claude: `<id>_custom`; Codex: `role: user_note`) */
  nota?: boolean;
  opcoes?: Opcao[]; padrao?: unknown; formato?: string;
}

type P = Record<string, unknown>;

function opcoesDe(p: P): Opcao[] | undefined {
  const one = (p.oneOf ?? p.anyOf) as { const: string; title?: string; description?: string }[] | undefined;
  if (Array.isArray(one)) return one.map((o) => ({ valor: String(o.const), titulo: o.title ?? String(o.const), descricao: o.description }));
  const en = p.enum as string[] | undefined;
  const nomes = p.enumNames as string[] | undefined;
  if (Array.isArray(en)) return en.map((v, k) => ({ valor: String(v), titulo: nomes?.[k] ?? String(v) }));
  return undefined;
}

export function camposDe(esquema: unknown): Campo[] {
  const s = (esquema ?? {}) as { properties?: Record<string, P>; required?: string[] };
  const req = new Set(s.required ?? []);
  return Object.entries(s.properties ?? {}).map(([id, p]) => {
    const meta = (p._meta as { codex?: { isSecret?: boolean; role?: string } } | undefined)?.codex;
    const base_ = id.replace(/_(custom|other)$/, "");
    const nota = meta?.role === "user_note" || (base_ !== id && !!s.properties?.[base_]);
    const base = { id, titulo: String(p.title ?? id), descricao: p.description as string | undefined, obrigatorio: req.has(id), padrao: p.default, secreto: !!meta?.isSecret, nota };
    if (p.type === "array") return { ...base, tipo: "multipla", opcoes: opcoesDe((p.items ?? {}) as P) ?? [] } as Campo;
    if (p.type === "boolean") return { ...base, tipo: "sim_nao" } as Campo;
    if (p.type === "number" || p.type === "integer") return { ...base, tipo: "numero" } as Campo;
    const ops = opcoesDe(p);
    if (ops) return { ...base, tipo: "escolha", opcoes: ops } as Campo;
    return { ...base, tipo: "texto", formato: p.format as string | undefined } as Campo;
  });
}

const vazio = (v: unknown) => v == null || v === "" || (Array.isArray(v) && v.length === 0);

function mostrar(v: unknown, c?: Campo): string {
  if (Array.isArray(v)) return v.map((x) => mostrar(x, c)).join(", ");
  if (typeof v === "boolean") return v ? "sim" : "não";
  const o = c?.opcoes?.find((x) => x.valor === v);
  return o ? o.titulo : String(v);
}

/** Uma pergunta do cartão para cada campo principal; o campo de observação entra junto da pergunta dele. */
function emPerguntas(campos: Campo[], mensagem: string | undefined) {
  const principais = campos.filter((c) => !c.nota);
  const notas = new Map<string, Campo>();
  for (const n of campos.filter((c) => c.nota)) {
    const dono = principais.find((c) => c.id === n.id.replace(/_(custom|other)$/, "")) ?? campos.slice(0, campos.indexOf(n)).reverse().find((c) => !c.nota);
    if (dono && !notas.has(dono.id)) notas.set(dono.id, n);
    else principais.push(n);
  }
  const perguntas = principais.map((c): DadosPergunta => {
    const titulo = c.titulo !== c.id ? c.titulo : undefined;
    const desc = c.descricao !== c.titulo ? c.descricao : undefined;
    // o título às vezes é só um rótulo curto, e a pergunta vem na descrição
    const naDesc = !!desc?.trim().endsWith("?") && !titulo?.trim().endsWith("?");
    const texto = c.tipo === "texto" || c.tipo === "numero";
    const nota = notas.get(c.id);
    const padrao = c.padrao;
    return {
      id: c.id, pergunta: (naDesc ? desc : titulo ?? desc) ?? mensagem ?? "Sua resposta", detalhe: naDesc ? undefined : titulo ? desc : undefined,
      opcional: !c.obrigatorio,
      tipo: texto ? "texto" : c.tipo === "multipla" ? "multipla" : "unica",
      opcoes: c.tipo === "sim_nao" ? [{ valor: "sim", titulo: "Sim" }, { valor: "nao", titulo: "Não" }] : c.opcoes,
      livre: !!nota, observacao: !!nota,
      entrada: c.secreto ? "password" : c.tipo === "numero" ? "number" : c.formato === "date" ? "date" : undefined,
      inicial: padrao === undefined ? undefined : texto ? { escrito: String(padrao) }
        : { marcadas: c.tipo === "sim_nao" ? [padrao ? "sim" : "nao"] : (Array.isArray(padrao) ? padrao : [padrao]).map(String) },
    };
  });
  return { principais, notas, perguntas };
}

export function Formulario({ e, i, mandar }: {
  e: { agente?: string; modo?: string; mensagem?: string; esquema?: unknown; url?: string; resposta?: unknown };
  i: number; mandar: (d: Record<string, unknown>) => void;
}) {
  const r = e.resposta as { acao: string; conteudo?: Record<string, unknown> } | null | undefined;
  const responder = (acao: string, conteudo?: Record<string, unknown>) => mandar({ op: "formulario", evento: i, acao, conteudo: conteudo ?? null });

  if (e.modo === "url") {
    return (
      <div className="cv-cartao cv-pergunta">
        <div className="cv-cartao-titulo"><ExternalLink size={14} /> {e.mensagem || "O agente pede que você abra um endereço"}</div>
        {e.url && <div className="cv-fraco cv-form-url">{e.url}</div>}
        {r ? <div className="cv-fraco">{r.acao === "accept" ? "Feito." : r.acao === "decline" ? "Você recusou." : "Cancelado."}</div> : (
          <div className="cv-permissao-botoes">
            {e.url && <button className="cv-opcao" onClick={() => abrirNoNavegador(e.url!)}><span><b>Abrir no navegador</b></span></button>}
            <button className="cv-botao" onClick={() => responder("accept", {})}><Check size={14} /> Pronto</button>
            <button className="cv-opcao" onClick={() => responder("decline")}><span><b>Recusar</b></span></button>
          </div>
        )}
      </div>
    );
  }

  // mensagens genéricas dos adaptadores (em inglês): o nome do agente basta
  const generica = !e.mensagem || /^(Please answer the following questions\.?|Codex needs your input to continue\.?|The agent has a question\.?)$/i.test(e.mensagem.trim());
  const mensagem = generica ? undefined : e.mensagem;
  const { principais, notas, perguntas } = emPerguntas(camposDe(e.esquema), mensagem);

  const enviar = (dadas: Dada[]) => {
    const c: Record<string, unknown> = {};
    principais.forEach((x, k) => {
      const d = dadas[k];
      const escrito = d.escrito.trim();
      const v = x.tipo === "multipla" ? d.marcadas : x.tipo === "sim_nao" ? (d.marcadas[0] === undefined ? undefined : d.marcadas[0] === "sim")
        : x.tipo === "escolha" ? d.marcadas[0] : x.tipo === "numero" ? (escrito ? Number(escrito) : undefined) : d.escrito;
      if (!vazio(v)) c[x.id] = v;
      const nota = notas.get(x.id);
      if (nota && escrito) c[nota.id] = d.escrito;
    });
    responder("accept", c);
  };

  const respondidas = r?.acao !== "accept" ? undefined : principais.map((x) => {
    const v = r.conteudo?.[x.id];
    const nota = notas.get(x.id);
    const dito = nota ? r.conteudo?.[nota.id] : undefined;
    return [vazio(v) ? "" : x.secreto ? "••••••" : mostrar(v, x), vazio(dito) ? "" : String(dito)].filter(Boolean).join(", ");
  });

  return (
    <div className="cv-componente">
      <Perguntas quem={nomeAgente(e.agente)} perguntas={perguntas} mensagem={perguntas.some((p) => p.pergunta === mensagem) ? undefined : mensagem}
        respondidas={respondidas} recusada={!r || r.acao === "accept" ? undefined : r.acao === "decline" ? "Você recusou responder" : "Cancelado"}
        aoEnviar={enviar} aoRecusar={() => responder("decline")} />
    </div>
  );
}
