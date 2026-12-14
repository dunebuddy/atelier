// O formulário que o agente pede (`elicitation/create` do ACP): as perguntas nativas dos agentes (o AskUserQuestion do
// Claude Code, o request_user_input do Codex, o ask_user do Antigravity) e os pedidos dos servidores MCP deles.
// O esquema é o do MCP: texto, número, sim/não, escolha (enum/oneOf) e escolha múltipla (array). A resposta volta
// como `accept` (com os valores), `decline` (recusou) ou `cancel`.
import { useState } from "react";
import { Check, CircleDot, ExternalLink, X } from "lucide-react";
import { abrirNoNavegador } from "../../api";
import { AGENTES, AgenteId } from "./agentes";

const nomeAgente = (a?: string) => (a && a in AGENTES ? AGENTES[a as AgenteId].nome : "O agente");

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

export function Formulario({ e, i, mandar }: {
  e: { agente?: string; modo?: string; mensagem?: string; esquema?: unknown; url?: string; resposta?: unknown };
  i: number; mandar: (d: Record<string, unknown>) => void;
}) {
  const campos = camposDe(e.esquema);
  // mensagens genéricas dos adaptadores (em inglês): o nome do agente basta
  const generica = !e.mensagem || /^(Please answer the following questions\.?|Codex needs your input to continue\.?|The agent has a question\.?)$/i.test(e.mensagem.trim());
  const mensagem = generica ? `${nomeAgente(e.agente)} pergunta` : e.mensagem;
  const [valores, setValores] = useState<Record<string, unknown>>(() =>
    Object.fromEntries(campos.filter((c) => c.padrao !== undefined).map((c) => [c.id, c.padrao])));
  const r = e.resposta as { acao: string; conteudo?: Record<string, unknown> } | null | undefined;
  const responder = (acao: string, conteudo?: Record<string, unknown>) => mandar({ op: "formulario", evento: i, acao, conteudo: conteudo ?? null });
  const por = (id: string, v: unknown) => setValores((x) => ({ ...x, [id]: v }));
  const prontos = campos.every((c) => !c.obrigatorio || !vazio(valores[c.id]));
  // uma escolha só (com ou sem a caixa de outra resposta): clicar já responde
  const principais = campos.filter((c) => !c.nota);
  const umClique = principais.length === 1 && principais[0].tipo === "escolha";
  const enviar = (extra?: Record<string, unknown>) => {
    const v = { ...valores, ...extra };
    const c: Record<string, unknown> = {};
    for (const x of campos) {
      const y = v[x.id];
      if (vazio(y)) continue;
      c[x.id] = x.tipo === "numero" ? Number(y) : y;
    }
    responder("accept", c);
  };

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

  return (
    <div className="cv-cartao cv-pergunta cv-formulario">
      <div className="cv-cartao-titulo"><CircleDot size={14} /> <span className="cv-form-msg">{mensagem}</span></div>
      {campos.map((c) => {
        const v = r?.conteudo?.[c.id] ?? valores[c.id];
        const travado = !!r;
        if (c.nota) {
          if (travado) return vazio(v) ? null : <div key={c.id} className="cv-resposta-livre">“{String(v)}”</div>;
          return (
            <input key={c.id} className="cv-opcao-livre cv-form-nota" value={String(v ?? "")} placeholder="Outra resposta ou observação (opcional)"
              onChange={(x) => por(c.id, x.target.value)} onKeyDown={(x) => { if (x.key === "Enter" && prontos) enviar(); }} />
          );
        }
        return (
          <div key={c.id} className="cv-form-campo">
            {(principais.length > 1 || c.titulo !== c.id) && (
              <div className="cv-form-rotulo"><b>{c.titulo}</b>{c.obrigatorio && !travado && <span className="cv-form-obrig"> *</span>}</div>
            )}
            {c.descricao && c.descricao !== c.titulo && <div className="cv-fraco cv-form-desc">{c.descricao}</div>}
            {(c.tipo === "escolha" || c.tipo === "multipla") && (c.opcoes ?? []).map((o, k) => {
              const marcada = c.tipo === "multipla" ? Array.isArray(v) && (v as string[]).includes(o.valor) : v === o.valor;
              return (
                <button key={o.valor} className={`cv-opcao${marcada ? " escolhida" : ""}`} disabled={travado}
                  onClick={() => {
                    if (c.tipo === "multipla") {
                      const l = Array.isArray(v) ? (v as string[]) : [];
                      por(c.id, l.includes(o.valor) ? l.filter((x) => x !== o.valor) : [...l, o.valor]);
                    } else if (umClique) enviar({ [c.id]: o.valor });
                    else por(c.id, o.valor);
                  }}>
                  <span className="cv-opcao-marca">{marcada ? <Check size={12} /> : k + 1}</span>
                  <span><b>{o.titulo}</b>{o.descricao && <span className="cv-opcao-desc">{o.descricao}</span>}</span>
                </button>
              );
            })}
            {c.tipo === "sim_nao" && (
              <div className="cv-form-simnao">
                {[true, false].map((b) => (
                  <button key={String(b)} className={`cv-chip-opcao${v === b ? " atual" : ""}`} disabled={travado} onClick={() => por(c.id, b)}>{b ? "Sim" : "Não"}</button>
                ))}
              </div>
            )}
            {(c.tipo === "texto" || c.tipo === "numero") && (travado
              ? <div className="cv-resposta-livre">{vazio(v) ? "—" : c.secreto ? "••••••" : `“${mostrar(v)}”`}</div>
              : <input className="cv-opcao-livre" type={c.secreto ? "password" : c.tipo === "numero" ? "number" : c.formato === "date" ? "date" : "text"}
                  value={String(v ?? "")} placeholder={campos.length === 1 ? "Sua resposta (Enter responde)" : ""}
                  onChange={(x) => por(c.id, x.target.value)}
                  onKeyDown={(x) => { if (x.key === "Enter" && prontos) enviar(); }} />
            )}
          </div>
        );
      })}
      {r ? (
        <div className="cv-fraco">{r.acao === "accept" ? (umClique ? "" : "Respondido.") : r.acao === "decline" ? "Você recusou responder." : "Cancelado."}</div>
      ) : (
        <div className="cv-permissao-botoes">
          {!umClique && <button className="cv-botao" disabled={!prontos} onClick={() => enviar()}><Check size={14} /> Responder</button>}
          <button className="cv-opcao cv-form-recusar" onClick={() => responder("decline")}><X size={13} /><span><b>Não responder</b></span></button>
        </div>
      )}
    </div>
  );
}
