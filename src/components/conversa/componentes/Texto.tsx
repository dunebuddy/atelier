// O texto do agente (e o dos blocos de texto): markdown com código, tabela e o botão de copiar.
import { isValidElement, memo, useContext, useDeferredValue, useRef, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Reply } from "lucide-react";
import { Codigo } from "./Codigo";
import { ComCopiar, copiarTabela } from "./Copiar";
import { ImagemExterna } from "./ImagemExterna";
import { imagemExterna } from "./urlImagem";
import { caminhoLocal, urlDaImagem, urlDoArquivo } from "../../../api";
import { menuDe } from "../../../menuContexto";
import { verImagem } from "../../VerImagem";
import { OrigemMensagemContext, ReferenciaContext } from "../referencias";

function TabelaDoTexto({ children }: { children?: ReactNode }) {
  const t = useRef<HTMLTableElement>(null);
  return (
    <ComCopiar className="nc-tabela" titulo="Copiar a tabela" texto={() => copiarTabela([...(t.current?.rows ?? [])].map((r) => [...r.cells].map((c) => c.textContent ?? "")))}>
      <div className="nc-tabela-rolo"><table ref={t}>{children}</table></div>
    </ComCopiar>
  );
}

/** `<br>` é comum em célula de tabela; o resto do HTML aparece como texto, sem rodar nada. */
interface No { type: string; value?: string; children?: No[] }
const quebras = () => (arvore: No) => {
  const passar = (n: No) => { if (n.type === "html" && /^<br\s*\/?>$/i.test(n.value ?? "")) { n.type = "break"; delete n.value; } n.children?.forEach(passar); };
  passar(arvore);
};
const PLUGINS = [remarkGfm, quebras];
// além de http(s), valem os documentos, arquivos do atelier e imagens embutidas (data:/blob:)
const endereco = (u: string, chave: string) => (
  /^(atelier|file):\/\//.test(u) || /^[a-z]:([\\/]|%5c)/i.test(u) || (chave === "src" && /^(data:image\/|blob:)/i.test(u))
    ? u
    : defaultUrlTransform(u)
);
/** `![](...)` com arquivo do computador: o núcleo serve. Imagem da internet: só carrega depois do clique (#117). */
function ImagemDoTexto({ src, alt, title }: { src?: string | Blob; alt?: string; title?: string }) {
  const refAcoes = useContext(ReferenciaContext);
  const origem = useContext(OrigemMensagemContext);
  const bruto = typeof src === "string" ? src : "";
  const externa = imagemExterna(bruto);
  if (externa) return <ImagemExterna url={externa.url} dominio={externa.dominio} alt={alt} title={title} />;
  // `/api/...` já é rota do núcleo local, não caminho no disco
  const caminho = bruto.startsWith("/api/") ? null : caminhoLocal(bruto);
  // reduzida, para uma conversa cheia de capturas não pesar; o GIF vai inteiro, senão para de se mexer
  const local = caminho && urlDaImagem(caminho, /\.gif$/i.test(caminho) ? undefined : 800);
  const imgSrc = local ?? (bruto || undefined);
  if (!refAcoes || !imgSrc) {
    return <img src={imgSrc} alt={alt ?? ""} title={title} loading="lazy" />;
  }
  const nome = alt?.trim() || (caminho ? caminho.split(/[\\/]/).pop() : undefined) || "imagem";
  const responder = () => {
    refAcoes.adicionar({
      tipo: "imagem",
      evento: origem?.evento,
      autor: origem?.autor,
      hora: origem?.hora,
      caminho: caminho ?? bruto,
      nome,
    });
  };
  const srcGrande = caminho ? urlDoArquivo(caminho) : imgSrc;
  return (
    <span
      className="cv-img-md"
      data-ref-imagem={caminho ?? bruto}
      onContextMenu={menuDe(() => [
        { rotulo: "Responder a isto", icone: <Reply size={14} />, ao: responder },
      ])}
    >
      <img
        src={imgSrc}
        alt={alt ?? ""}
        title={title || "Clique para ampliar"}
        loading="lazy"
        onClick={(e) => {
          e.stopPropagation();
          verImagem([{ src: srcGrande, nome, responder }], 0);
        }}
      />
      <button
        type="button"
        className="cv-miniatura-resp"
        title="Responder a isto"
        onMouseDown={(e) => e.preventDefault()}
        onClick={(e) => {
          e.stopPropagation();
          responder();
        }}
      >
        <Reply size={12} /> <span>Responder</span>
      </button>
    </span>
  );
}

const PARTES = {
  img: ImagemDoTexto,
  table: TabelaDoTexto,
  pre: ({ children }: { children?: ReactNode }) => {
    if (!isValidElement<{ className?: string; children?: unknown }>(children)) return <pre>{children}</pre>;
    return <Codigo linguagem={/language-(\S+)/.exec(children.props.className ?? "")?.[1]} codigo={String(children.props.children ?? "").replace(/\n$/, "")} />;
  },
};

/** Quem clica nos links é quem está em volta (Markdown.tsx e o programa do `mostrar`). */
export const Texto = memo(function Texto({ texto, className = "" }: { texto: string; className?: string }) {
  // enquanto o agente escreve, o desenho fica atrás do texto em vez de travar a tela
  const t = useDeferredValue(texto).replace(/(^|[\s(])#([0-9a-f]{7})\b/g, "$1[#$2](atelier://doc/$2)");
  return (
    <div className={`nc-texto ${className}`}>
      <ReactMarkdown remarkPlugins={PLUGINS} urlTransform={endereco} components={PARTES}>{t}</ReactMarkdown>
    </div>
  );
});
