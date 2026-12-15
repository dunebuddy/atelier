// O texto do agente, a pergunta e os botões de copiar, desenhados com os componentes do pacote do OpenUI (os mesmos
// de OpenUI.tsx). Carregado à parte da conversa, porque o pacote é grande.
import { memo, useDeferredValue, useRef, useState, type ReactNode } from "react";
import remarkGfm from "remark-gfm";
import { defaultUrlTransform } from "react-markdown";
import { Button, IconButton, Input, MarkDownRenderer, OptionCards, Table } from "@openuidev/react-ui";
import { Check, Copy } from "lucide-react";
import { ComTema } from "./openuiComTema";

/** Copiar, com o visto de "copiado" no próprio botão. */
function Copiar({ titulo, copiar, className }: { titulo: string; copiar: () => Promise<void>; className?: string }) {
  const [feito, setFeito] = useState(false);
  const t = feito ? "Copiado" : titulo;
  return <IconButton className={className} variant="tertiary" size="extra-small" icon={feito ? <Check /> : <Copy />} title={t} aria-label={t}
    onClick={() => { void copiar().then(() => { setFeito(true); window.setTimeout(() => setFeito(false), 1500); }); }} />;
}

function tabelaEmMarkdown(t: HTMLTableElement) {
  const l = [...t.rows].map((r) => `| ${[...r.cells].map((c) => (c.textContent ?? "").trim().replace(/\|/g, "\\|")).join(" | ")} |`);
  l.splice(1, 0, `|${" --- |".repeat(t.rows[0]?.cells.length ?? 0)}`);
  return l.join("\n");
}
/** Com formatação para quem entende HTML (documento, e-mail, planilha) e em markdown para quem só aceita texto. */
async function copiarTabela(t: HTMLTableElement) {
  const limpa = document.createElement("table");
  limpa.setAttribute("border", "1");
  for (const r of t.rows) { const tr = limpa.insertRow(); for (const c of r.cells) { const x = document.createElement(c.tagName); x.textContent = c.textContent; tr.append(x); } }
  const texto = tabelaEmMarkdown(t), b = (s: string, type: string) => new Blob([s], { type });
  try { await navigator.clipboard.write([new ClipboardItem({ "text/html": b(limpa.outerHTML, "text/html"), "text/plain": b(texto, "text/plain") })]); }
  catch { await navigator.clipboard.writeText(texto); }
}
function TabelaComCopiar({ children }: { children?: ReactNode }) {
  const caixa = useRef<HTMLDivElement>(null);
  return (
    <div className="cvr-tabela" ref={caixa}>
      <Table>{children}</Table>
      <Copiar className="cvr-copiar" titulo="Copiar a tabela" copiar={async () => { const t = caixa.current?.querySelector("table"); if (t) await copiarTabela(t); }} />
    </div>
  );
}
/** `<br>` é comum em célula de tabela; o resto do HTML aparece como texto, sem rodar nada. */
interface No { type: string; value?: string; children?: No[] }
const quebras = () => (arvore: No) => {
  const passar = (n: No) => { if (n.type === "html" && /^<br\s*\/?>$/i.test(n.value ?? "")) { n.type = "break"; delete n.value; } n.children?.forEach(passar); };
  passar(arvore);
};
const OPCOES = {
  remarkPlugins: [remarkGfm, quebras],
  // o pacote só deixa passar http(s); aqui também valem os documentos e os arquivos do atelier
  urlTransform: (u: string) => (/^(atelier|file):\/\//.test(u) || /^[a-z]:[\\/]/i.test(u) ? u : defaultUrlTransform(u)),
  components: { table: TabelaComCopiar },
};

export const Texto = memo(function Texto({ texto }: { texto: string }) {
  // enquanto o agente escreve, o desenho fica atrás do texto em vez de travar a tela
  const t = useDeferredValue(texto).replace(/(^|[\s(])#([0-9a-f]{7})\b/g, "$1[#$2](atelier://doc/$2)");
  return <ComTema><div className="cvr cv-openui"><MarkDownRenderer textMarkdown={t} options={OPCOES} /></div></ComTema>;
});

export interface DadosPergunta { pergunta: string; detalhe?: string | null; opcoes?: string[] | null; multipla?: boolean; livre?: boolean }
export function PerguntaOpenUI({ s, resposta, responder }: { s: DadosPergunta; resposta: string[] | null; responder: (v: string | string[]) => void }) {
  const [marcadas, setMarcadas] = useState<string[]>([]);
  const [livre, setLivre] = useState("");
  const opcoes = s.opcoes ?? [];
  const fora = resposta?.filter((r) => !opcoes.includes(r)) ?? [];
  return (
    <ComTema><div className={"cvr-pergunta cv-openui" + (resposta ? " respondida" : "")}>
      <div className="cvr-pergunta-titulo">{s.pergunta}</div>
      {s.detalhe && <div className="cvr-pergunta-detalhe">{s.detalhe}</div>}
      {opcoes.length > 0 && <OptionCards type={s.multipla ? "multiple" : "single"} items={opcoes.map((o) => ({ value: o, title: o }))} selected={resposta ?? marcadas} disabled={!!resposta}
        onToggle={(v) => (s.multipla ? setMarcadas((m) => (m.includes(v) ? m.filter((x) => x !== v) : [...m, v])) : responder(v))} />}
      {!resposta && s.multipla && <Button size="small" disabled={!marcadas.length} onClick={() => responder(marcadas)} iconLeft={<Check />}>Responder</Button>}
      {!resposta && (s.livre || !opcoes.length) && (
        <Input size="medium" value={livre} placeholder={opcoes.length ? "Outra coisa… (Enter responde)" : "Sua resposta (Enter responde)"} onChange={(e) => setLivre(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Enter" && livre.trim()) responder(livre.trim()); }} />
      )}
      {fora.length > 0 && <div className="cvr-pergunta-detalhe">“{fora.join(", ")}”</div>}
    </div></ComTema>
  );
}

/** O botão do cabeçalho do bloco: a resposta inteira, em markdown. */
export function CopiarResposta({ texto }: { texto: string }) {
  return <ComTema><span className="cv-openui cvr-copiar-tudo"><Copiar titulo="Copiar a resposta inteira" copiar={() => navigator.clipboard.writeText(texto)} /></span></ComTema>;
}
