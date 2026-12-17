// Vários campos e um Enviar. Depois de enviar, fica travado mostrando o que foi respondido.
import { useState } from "react";
import { Campo } from "./campos/Campo";
import { CampoData, textoDoPeriodo, type Periodo } from "./campos/CampoData";
import { CampoTexto } from "./campos/CampoTexto";
import { Chaves } from "./campos/Chaves";
import { Deslizante } from "./campos/Deslizante";
import { Escolha, type OpcaoComIcone } from "./campos/Escolha";
import { ListaSuspensa } from "./campos/ListaSuspensa";
import { Botao, type TipoBotao } from "./Botao";
import { Entrada } from "./Entrada";
import { numero } from "./formato";

export interface Regras {
  obrigatorio?: boolean; email?: boolean; endereco?: boolean; numero?: boolean;
  min?: number; max?: number; minLetras?: number; maxLetras?: number; padrao?: string;
}

export interface DadosCampo {
  nome: string;
  rotulo: string;
  dica?: string;
  tipo: "texto" | "lista" | "data" | "periodo" | "deslizante" | "uma" | "varias" | "chaves";
  entrada?: "text" | "email" | "password" | "number" | "url";
  regras?: Regras;
  formato?: "linhas" | "cartoes" | "pilulas";
  opcoes?: OpcaoComIcone[];
  exemplo?: string;
  linhas?: number;
  min?: number;
  max?: number;
  passo?: number;
  degraus?: boolean;
  padrao?: unknown;
}

export interface BotaoDoForm {
  rotulo: string;
  tipo?: TipoBotao;
  perigo?: boolean;
  /** só sai com os campos certos */
  valida?: boolean;
  /** leva o que foi preenchido */
  comValores?: boolean;
}

export type Valores = Record<string, unknown>;

const comLista = (t: DadosCampo["tipo"]) => t === "uma" || t === "varias" || t === "chaves";

function inicial(c: DadosCampo, dado: unknown): unknown {
  const v = dado ?? c.padrao;
  if (c.tipo === "data" || c.tipo === "periodo") {
    const [a, b] = Array.isArray(v) ? v : [v, null];
    const d = (x: unknown) => (typeof x === "string" && x && !Number.isNaN(Date.parse(x)) ? new Date(/^\d{4}-\d\d-\d\d$/.test(x) ? `${x}T00:00` : x) : null);
    return [d(a), d(b)];
  }
  if (c.tipo === "deslizante") return typeof v === "number" ? v : c.min ?? 0;
  if (comLista(c.tipo)) return Array.isArray(v) ? v.map(String) : v == null || v === "" ? [] : [String(v)];
  return v == null ? "" : String(v);
}

function textoDe(c: DadosCampo, v: unknown): string {
  if (c.tipo === "data" || c.tipo === "periodo") return textoDoPeriodo(v as Periodo, c.tipo === "periodo");
  const titulo = (x: string) => c.opcoes?.find((o) => o.valor === x)?.titulo ?? x;
  if (Array.isArray(v)) return (v as string[]).map(titulo).join(", ");
  if (typeof v === "number") return numero(v);
  return c.tipo === "lista" ? titulo(String(v ?? "")) : String(v ?? "");
}

function erroDe(c: DadosCampo, v: unknown): string | undefined {
  const r = c.regras ?? {};
  const t = textoDe(c, v).trim();
  if (!t) return r.obrigatorio ? (comLista(c.tipo) || c.tipo === "lista" ? "Escolha pelo menos uma opção" : "Preencha este campo") : undefined;
  if (r.email && !/^\S+@\S+\.\S+$/.test(t)) return "Escreva um e-mail válido";
  if (r.endereco && !/^[a-z][a-z0-9+.-]*:\/\/\S+$/i.test(t)) return "Escreva um endereço válido";
  if (r.numero) {
    const n = typeof v === "number" ? v : Number(t.replace(",", "."));
    if (Number.isNaN(n)) return "Tem de ser um número";
    if (r.min != null && n < r.min) return `O mínimo é ${numero(r.min)}`;
    if (r.max != null && n > r.max) return `O máximo é ${numero(r.max)}`;
  }
  if (r.minLetras != null && t.length < r.minLetras) return `Pelo menos ${r.minLetras} letras`;
  if (r.maxLetras != null && t.length > r.maxLetras) return `No máximo ${r.maxLetras} letras`;
  if (r.padrao) {
    try { if (!new RegExp(r.padrao).test(t)) return "Formato inválido"; } catch { /* padrão que não é uma expressão: não vale */ }
  }
}

function Controle({ c, v, mudar, travado }: { c: DadosCampo; v: unknown; mudar: (v: unknown) => void; travado?: boolean }) {
  const comum = { rotulo: c.rotulo, desligado: travado };
  if (c.tipo === "lista") return <ListaSuspensa {...comum} valor={v as string} mudar={mudar} opcoes={c.opcoes ?? []} exemplo={c.exemplo} />;
  if (c.tipo === "data" || c.tipo === "periodo") return <CampoData {...comum} valor={v as Periodo} mudar={mudar} periodo={c.tipo === "periodo"} />;
  if (c.tipo === "deslizante") return <Deslizante {...comum} valor={v as number} mudar={mudar} min={c.min ?? 0} max={c.max ?? 100} passo={c.passo} degraus={c.degraus} />;
  if (c.tipo === "uma" || c.tipo === "varias") return <Escolha {...comum} valor={v as string[]} mudar={mudar} opcoes={c.opcoes ?? []} multipla={c.tipo === "varias"} formato={c.formato} />;
  if (c.tipo === "chaves") return <Chaves desligado={travado} valor={v as string[]} mudar={mudar} opcoes={c.opcoes ?? []} />;
  return <CampoTexto {...comum} valor={v as string} mudar={mudar} exemplo={c.exemplo} linhas={c.linhas} tipo={c.entrada} />;
}

export function Formulario({ quem, titulo, nota, campos, botoes, feito, dados, aoAgir }: {
  quem: string; titulo?: string; nota?: string; campos: DadosCampo[]; botoes: BotaoDoForm[];
  /** já respondido: o que o cabeçalho diz */
  feito?: string;
  /** o que foi respondido, gravado na conversa */
  dados?: Valores;
  /** `linhas`: "- Rótulo: valor", uma por campo preenchido */
  aoAgir: (botao: number, linhas: string[], valores: Valores) => void;
}) {
  const [mudados, setMudados] = useState<Valores>({});
  const [tentou, setTentou] = useState(false);
  const travado = feito != null;
  const valor = (c: DadosCampo) => (c.nome in mudados ? mudados[c.nome] : inicial(c, dados?.[c.nome]));
  const clicar = (i: number) => {
    const b = botoes[i];
    if (b.valida) {
      setTentou(true);
      if (campos.some((c) => erroDe(c, valor(c)))) return;
    }
    const linhas = !b.comValores ? [] : campos.map((c) => {
      const t = textoDe(c, valor(c)) || (c.tipo === "chaves" ? "nenhuma ligada" : "");
      return t && `- ${c.rotulo}: ${t}`;
    }).filter(Boolean);
    // a senha vai ao agente, mas não fica gravada no componente
    const gravar = b.comValores ? Object.fromEntries(campos.filter((c) => c.entrada !== "password").map((c) => [c.nome, valor(c)])) : {};
    aoAgir(i, linhas, gravar);
  };
  return (
    <Entrada quem={quem} titulo={titulo} feito={feito}>
      {nota && <p className="nc-fraco">{nota}</p>}
      <div className="nc-formulario">
        {campos.map((c, i) => (
          <Campo key={i} rotulo={c.rotulo} dica={c.dica} obrigatorio={c.regras?.obrigatorio && !travado} erro={tentou && !travado ? erroDe(c, valor(c)) : undefined}>
            <Controle c={c} v={valor(c)} travado={travado} mudar={(v) => setMudados((x) => ({ ...x, [c.nome]: v }))} />
          </Campo>
        ))}
      </div>
      {!travado && botoes.length > 0 && (
        <div className="nc-perg-pe">
          {botoes.map((b, i) => <Botao key={i} tipo={b.tipo} perigo={b.perigo} aoClicar={() => clicar(i)}>{b.rotulo}</Botao>)}
        </div>
      )}
    </Entrada>
  );
}
