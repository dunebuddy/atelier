import { CSSProperties, lazy, memo, ReactNode, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDownToLine,
  ArrowUpToLine,
  Code2,
  Copy,
  ExternalLink,
  Eye,
  File,
  FileSpreadsheet,
  FileText,
  Film,
  Globe,
  Image as ImageIcon,
  Music,
  Pencil,
  Trash2,
} from "lucide-react";
import { Esquema, opcoesDe, Resumo, urlDaMiniatura, urlDoArquivo } from "../../api";
import {
  dominioDaUrl,
  ehCorHex,
  ehCorPaleta,
  ehImagemArquivo,
  ehMarkdownArquivo,
  ehTextoPrevia,
  extensaoDoArquivo,
  FormaPreenchimento,
  FormaTipo,
  juntarCaminho,
  Lado,
  LADOS,
  NoArquivo,
  NoDoc,
  NoForma,
  NoLink,
  NoMapa,
  nomeDoArquivo,
  pastaDoArquivo,
} from "../../mapa";
import { menuDe } from "../../menuContexto";
import { Etiqueta } from "../Valor";
import type { EditorMd } from "../EditorMarkdown";
import {
  carregarCorpoDoc,
  carregarTextoArquivo,
  chaveCacheDoc,
  corTextoContraste,
  ehSvgArquivo,
  marcarDocStatus,
  obterArquivoEmCache,
  obterDocEmCache,
  obterStatusDoc,
  obterVersaoArquivo,
  obterVersaoArquivoEmCache,
  removerH1Duplicado,
  verificarDocExiste,
} from "./conteudoMapa";
import { MarkdownMapa } from "./MarkdownMapa";

const EditorMarkdown = lazy(() => import("../EditorMarkdown").then((m) => ({ default: m.EditorMarkdown })));

export type DirecaoRedim = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";

type MarkedModulo = typeof import("marked");

// Observador único e leve de troca de tema para recalcular contraste de formas sólidas
const ouvintesTema = new Set<() => void>();
let observadorTema: MutationObserver | null = null;

function useTemaTick(ativo: boolean): number {
  const [tick, setTick] = useState(0);
  useEffect(() => {
    if (!ativo || typeof document === "undefined") return;
    const f = () => setTick((n) => n + 1);
    ouvintesTema.add(f);
    if (!observadorTema) {
      observadorTema = new MutationObserver(() => ouvintesTema.forEach((cb) => cb()));
      observadorTema.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["data-tema", "style"],
      });
    }
    return () => {
      ouvintesTema.delete(f);
      if (ouvintesTema.size === 0 && observadorTema) {
        observadorTema.disconnect();
        observadorTema = null;
      }
    };
  }, [ativo]);
  return tick;
}

/** Container rolável que aplica fade suave no rodapé quando há conteúdo oculto abaixo. */
function CorpoRolavel({
  className = "mp-corpo mp-corpo-rolavel",
  dep,
  children,
}: {
  className?: string;
  dep?: unknown;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [temMais, setTemMais] = useState(false);

  const checar = useCallback(() => {
    const el = ref.current;
    if (!el) return;
    const mais = el.scrollHeight > el.clientHeight + 2 && el.scrollTop + el.clientHeight < el.scrollHeight - 2;
    setTemMais((a) => (a === mais ? a : mais));
  }, []);

  useLayoutEffect(() => {
    checar();
  }, [checar, dep]);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const obs = new ResizeObserver(checar);
    obs.observe(el);
    return () => obs.disconnect();
  }, [checar]);

  return (
    <div ref={ref} className={`${className}${temMais ? " tem-mais-baixo" : ""}`} onScroll={checar}>
      {children}
    </div>
  );
}

function iconeDeArquivo(ext: string, tam = 14) {
  const P = { size: tam, strokeWidth: 1.75 };
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif"].includes(ext)) return <ImageIcon {...P} />;
  if (["mp4", "webm", "mov", "m4v"].includes(ext)) return <Film {...P} />;
  if (["mp3", "wav", "ogg", "m4a", "flac"].includes(ext)) return <Music {...P} />;
  if (["xlsx", "xlsm", "xls", "ods", "csv", "tsv"].includes(ext)) return <FileSpreadsheet {...P} />;
  if (["md", "markdown", "pdf", "docx", "doc", "txt"].includes(ext)) return <FileText {...P} />;
  if (["json", "ts", "tsx", "js", "jsx", "rs", "py", "sql", "yaml", "yml", "toml", "html", "css"].includes(ext)) return <Code2 {...P} />;
  return <File {...P} />;
}

function textoResumoLod(no: NoMapa, resumo?: Resumo | null): string {
  switch (no.type) {
    case "text": {
      const primeira = no.text.split("\n").find((l) => l.trim()) ?? "";
      return primeira.replace(/^#+\s*/, "").trim() || "Nota";
    }
    case "group": return no.label?.trim() || "Grupo";
    case "file": return no.label?.trim() || nomeDoArquivo(no.file) || "Arquivo";
    case "doc": return no.label?.trim() || resumo?.titulo || `#${no.doc}`;
    case "link": return no.label?.trim() || dominioDaUrl(no.url) || no.url;
    case "shape": return no.text?.trim() || "Forma";
    default: return String((no as { type: string }).type);
  }
}

function PreviaArquivo({
  no,
  pasta,
  tituloCabeca,
  md,
  revalidarTick,
  aoAbrirUrl,
}: {
  no: NoArquivo;
  pasta: string;
  tituloCabeca: string;
  md: MarkedModulo | null;
  revalidarTick: number;
  aoAbrirUrl: (url: string) => void;
}) {
  const caminhoAbs = useMemo(() => juntarCaminho(pasta, no.file), [pasta, no.file]);
  const pastaArq = useMemo(() => pastaDoArquivo(caminhoAbs) || pasta, [caminhoAbs, pasta]);
  const ext = useMemo(() => extensaoDoArquivo(no.file), [no.file]);
  const ehImg = ehImagemArquivo(no.file);
  const ehSvg = ehSvgArquivo(no.file);
  const ehMd = ehMarkdownArquivo(no.file);
  const ehTxt = ehTextoPrevia(no.file);
  const [erroMini, setErroMini] = useState(false);
  const [versaoImg, setVersaoImg] = useState<string | null>(() => obterVersaoArquivoEmCache(caminhoAbs) ?? null);
  const [conteudo, setConteudo] = useState<string | null>(() =>
    ehTxt ? obterArquivoEmCache(caminhoAbs) ?? null : null,
  );

  useEffect(() => {
    setErroMini(false);
  }, [caminhoAbs]);

  useEffect(() => {
    if (!ehImg) return;
    let vivo = true;
    obterVersaoArquivo(caminhoAbs, revalidarTick > 0)
      .then((v) => {
        if (vivo) setVersaoImg(v);
      })
      .catch(() => {});
    return () => { vivo = false; };
  }, [caminhoAbs, ehImg, revalidarTick]);

  useEffect(() => {
    if (!ehTxt) return;
    const deveRevalidar = revalidarTick > 0;
    if (!deveRevalidar) {
      const emCache = obterArquivoEmCache(caminhoAbs);
      if (emCache !== undefined) {
        setConteudo(emCache);
        return;
      }
    }
    let vivo = true;
    carregarTextoArquivo(caminhoAbs, no.file, deveRevalidar)
      .then((t) => {
        if (vivo) setConteudo(t);
      })
      .catch(() => {
        if (vivo) setConteudo("");
      });
    return () => { vivo = false; };
  }, [caminhoAbs, no.file, ehTxt, revalidarTick]);

  const mdLimpo = useMemo(
    () => (ehMd && conteudo ? removerH1Duplicado(conteudo, tituloCabeca) : ""),
    [ehMd, conteudo, tituloCabeca],
  );

  if (ehImg) {
    const baseSrc = ehSvg || erroMini ? urlDoArquivo(caminhoAbs) : urlDaMiniatura(caminhoAbs, 960);
    const src = versaoImg ? `${baseSrc}&v=${encodeURIComponent(versaoImg)}` : baseSrc;
    return (
      <div className="mp-arq-img-wrap">
        <img
          className="mp-arq-img"
          src={src}
          alt={no.label || nomeDoArquivo(no.file)}
          loading="lazy"
          onError={() => { if (!erroMini) setErroMini(true); }}
        />
      </div>
    );
  }

  if (ehMd && conteudo !== null) {
    if (!conteudo.trim()) {
      return <div className="mp-corpo"><span className="mp-vazio-texto">Arquivo vazio</span></div>;
    }
    return (
      <CorpoRolavel dep={mdLimpo}>
        <MarkdownMapa texto={mdLimpo} pasta={pastaArq} md={md} aoAbrirUrl={aoAbrirUrl} />
      </CorpoRolavel>
    );
  }

  if (ehTxt && conteudo) {
    return (
      <CorpoRolavel dep={conteudo}>
        <pre className="mp-arq-previa">{conteudo}</pre>
      </CorpoRolavel>
    );
  }

  return (
    <div className="mp-corpo">
      <div className="mp-arq-generico">
        {iconeDeArquivo(ext, 26)}
        {ext && <span className="mp-arq-ext">.{ext}</span>}
        <span className="mp-arq-caminho" title={no.file}>{no.file}</span>
      </div>
    </div>
  );
}

function PreviaDoc({
  no,
  pasta,
  tituloCabeca,
  resumo,
  md,
  aoAbrirUrl,
}: {
  no: NoDoc;
  pasta: string;
  tituloCabeca: string;
  resumo: Resumo | null;
  md: MarkedModulo | null;
  aoAbrirUrl: (url: string) => void;
}) {
  const chave = chaveCacheDoc(no.doc, resumo);
  const [corpo, setCorpo] = useState<string>(() => (resumo ? obterDocEmCache(chave) ?? "" : ""));
  const [statusDoc, setStatusDoc] = useState<"carregando" | "ok" | "ausente">(() => {
    if (resumo) return "ok";
    return obterStatusDoc(no.doc) ?? "carregando";
  });

  useEffect(() => {
    if (resumo) {
      marcarDocStatus(no.doc, "ok");
      setStatusDoc("ok");
      const emCache = obterDocEmCache(chave);
      if (emCache !== undefined) {
        setCorpo(emCache);
        return;
      }
      let vivo = true;
      carregarCorpoDoc(resumo, chave)
        .then((c) => {
          if (vivo) setCorpo(c);
        })
        .catch(() => {});
      return () => { vivo = false; };
    }

    setCorpo("");
    const salvo = obterStatusDoc(no.doc);
    if (salvo === "ausente") {
      setStatusDoc("ausente");
      return;
    }
    let vivo = true;
    const t = window.setTimeout(() => {
      verificarDocExiste(no.doc).then((st) => {
        if (vivo) setStatusDoc(st);
      });
    }, 180);
    return () => {
      vivo = false;
      window.clearTimeout(t);
    };
  }, [no.doc, resumo, chave]);

  const corpoLimpo = useMemo(
    () => (corpo.trim() ? removerH1Duplicado(corpo, tituloCabeca) : ""),
    [corpo, tituloCabeca],
  );

  if (!resumo) {
    return (
      <div className="mp-corpo">
        <span className="mp-doc-ausente">
          {statusDoc === "ausente" ? `Documento #${no.doc} não encontrado` : "Carregando documento…"}
        </span>
      </div>
    );
  }

  if (!corpoLimpo.trim()) {
    return (
      <div className="mp-corpo">
        <span className="mp-vazio-texto">Sem conteúdo no corpo</span>
      </div>
    );
  }

  return (
    <CorpoRolavel dep={corpoLimpo}>
      <MarkdownMapa texto={corpoLimpo} pasta={pasta} md={md} aoAbrirUrl={aoAbrirUrl} />
    </CorpoRolavel>
  );
}

function InputInline({
  className,
  inicial,
  placeholder,
  aoSalvar,
  aoCancelar,
}: {
  className?: string;
  inicial: string;
  placeholder?: string;
  aoSalvar: (valor: string) => void;
  aoCancelar: () => void;
}) {
  const cancelouRef = useRef(false);
  return (
    <input
      className={className}
      autoFocus
      defaultValue={inicial}
      placeholder={placeholder}
      onPointerDown={(e) => e.stopPropagation()}
      onBlur={(e) => {
        if (cancelouRef.current) return;
        aoSalvar(e.currentTarget.value.trim());
      }}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") {
          e.preventDefault();
          cancelouRef.current = true;
          aoSalvar(e.currentTarget.value.trim());
        } else if (e.key === "Escape") {
          e.preventDefault();
          cancelouRef.current = true;
          aoCancelar();
        }
      }}
    />
  );
}

function EditorLinkInline({
  no,
  aoSalvar,
  aoSair,
}: {
  no: NoLink;
  aoSalvar: (patch: Partial<NoLink>) => void;
  aoSair: () => void;
}) {
  const [url, setUrl] = useState(no.url);
  const [label, setLabel] = useState(no.label ?? "");
  const [text, setText] = useState(no.text ?? "");
  const caixaRef = useRef<HTMLDivElement>(null);
  const cancelouRef = useRef(false);

  const confirmar = () => {
    const patch: Partial<NoLink> = {
      url: url.trim() || no.url,
      label: label.trim() || undefined,
      text: text.trim() || undefined,
    };
    aoSalvar(patch);
    aoSair();
  };

  return (
    <div
      ref={caixaRef}
      className="mp-link-form"
      onPointerDown={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Escape") {
          e.preventDefault();
          cancelouRef.current = true;
          aoSair();
          return;
        }
        const ehTextarea = e.target instanceof HTMLTextAreaElement;
        if (e.key === "Enter" && (!ehTextarea || e.ctrlKey || e.metaKey)) {
          e.preventDefault();
          cancelouRef.current = true;
          confirmar();
        }
      }}
      onBlur={(e) => {
        if (cancelouRef.current) return;
        if (!caixaRef.current?.contains(e.relatedTarget as Node | null)) confirmar();
      }}
    >
      <input autoFocus value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://…" aria-label="Endereço" />
      <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Título (opcional)" aria-label="Título" />
      <textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="Nota opcional… (Ctrl+Enter salva)" aria-label="Nota" />
    </div>
  );
}

function coresForma(
  no: NoForma,
  selecionado: boolean,
): { estilo?: CSSProperties; fillSvg?: string; strokeSvg?: string } {
  const forma: FormaTipo = no.shape ?? "rounded";
  const preench: FormaPreenchimento = no.fill ?? "soft";

  // Garante contraste ≥ 4,5:1 em qualquer forma sólida (tanto cores 1..6, quanto sem cor, quanto #hex)
  const corTextoSolido = preench === "solid" && forma !== "plain" ? corTextoContraste(no.color) : undefined;

  if (!ehCorHex(no.color)) {
    return corTextoSolido ? { estilo: { color: corTextoSolido } } : {};
  }

  const hex = no.color!.trim();

  if (forma === "plain") {
    return { estilo: { color: hex } };
  }

  if (forma === "diamond") {
    const fillSvg = preench === "solid"
      ? hex
      : preench === "none"
        ? "transparent"
        : `color-mix(in srgb, ${hex} 16%, var(--bg-elev))`;
    const strokeSvg = selecionado ? "var(--acento)" : `color-mix(in srgb, ${hex} 52%, var(--borda-forte))`;
    return {
      estilo: corTextoSolido ? { color: corTextoSolido } : undefined,
      fillSvg,
      strokeSvg,
    };
  }

  if (preench === "solid") {
    return {
      estilo: {
        background: hex,
        borderColor: selecionado ? undefined : hex,
        color: corTextoSolido,
      },
    };
  }

  if (preench === "none") {
    return {
      estilo: {
        background: "transparent",
        borderColor: selecionado ? undefined : hex,
      },
    };
  }

  return {
    estilo: {
      background: `color-mix(in srgb, ${hex} 16%, var(--bg-elev))`,
      borderColor: selecionado ? undefined : `color-mix(in srgb, ${hex} 52%, var(--borda-forte))`,
    },
  };
}

function ConteudoForma({
  no,
  selecionado,
  editando,
  fillSvg,
  strokeSvg,
  aoMudarNo,
  aoSairEdicao,
}: {
  no: NoForma;
  selecionado: boolean;
  editando: boolean;
  fillSvg?: string;
  strokeSvg?: string;
  aoMudarNo: (id: string, patch: Record<string, unknown>, imediato?: boolean) => void;
  aoSairEdicao: () => void;
}) {
  const forma: FormaTipo = no.shape ?? "rounded";
  const preench: FormaPreenchimento = no.fill ?? "soft";
  const [valor, setValor] = useState(no.text ?? "");
  const inicialRef = useRef(no.text ?? "");
  const cancelouRef = useRef(false);

  useEffect(() => {
    setValor(no.text ?? "");
    if (editando) {
      inicialRef.current = no.text ?? "";
      cancelouRef.current = false;
    }
  }, [no.text, editando]);

  const confirmar = () => {
    aoMudarNo(no.id, { text: valor }, true);
    aoSairEdicao();
  };

  const cancelar = () => {
    cancelouRef.current = true;
    setValor(inicialRef.current);
    aoMudarNo(no.id, { text: inicialRef.current }, false);
    aoSairEdicao();
  };

  const corPaleta = ehCorPaleta(no.color) ? no.color : null;
  const fillLosango = fillSvg ?? (
    preench === "none"
      ? "transparent"
      : preench === "solid"
        ? (corPaleta ? `var(--mp-t${corPaleta})` : "var(--acento)")
        : (corPaleta ? `var(--mp-fc${corPaleta})` : "var(--bg-elev)")
  );
  const strokeLosango = selecionado || editando
    ? "var(--acento)"
    : (strokeSvg ?? (corPaleta ? `var(--mp-fb${corPaleta})` : "var(--borda-forte)"));

  return (
    <>
      {forma === "diamond" && (
        <svg className="mp-forma-svg" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden>
          <polygon
            points="50,2 98,50 50,98 2,50"
            fill={fillLosango}
            stroke={strokeLosango}
            strokeWidth={selecionado || editando ? 2.2 : 1.25}
            vectorEffect="non-scaling-stroke"
          />
        </svg>
      )}
      <div className="mp-forma-miolo">
        {editando ? (
          <textarea
            className="mp-forma-input"
            autoFocus
            value={valor}
            placeholder={forma === "plain" ? "Texto solto…" : "Rótulo…"}
            onPointerDown={(e) => e.stopPropagation()}
            onChange={(e) => {
              setValor(e.target.value);
              aoMudarNo(no.id, { text: e.target.value }, false);
            }}
            onBlur={() => {
              if (!cancelouRef.current) confirmar();
            }}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Escape") {
                e.preventDefault();
                cancelar();
              } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
                e.preventDefault();
                cancelouRef.current = true;
                confirmar();
              }
            }}
          />
        ) : (
          <div className={`mp-forma-texto${!no.text?.trim() ? " vazio" : ""}`}>
            {no.text?.trim() || (forma === "plain" ? "Texto solto" : "")}
          </div>
        )}
      </div>
    </>
  );
}

export const Cartao = memo(function Cartao({
  no,
  pasta,
  esquema,
  md,
  resumo,
  revalidarTick,
  selecionado,
  editando,
  manipulando,
  simplificado,
  destaque,
  buscaFoco,
  alvoSeta,
  aoIniciarArraste,
  aoIniciarRedim,
  aoIniciarSeta,
  aoDuploClique,
  aoEditar,
  aoAbrir,
  aoAbrirExterno,
  aoMudarNo,
  aoSairEdicao,
  aoDuplicar,
  aoTrazerFrente,
  aoEnviarTras,
  aoExcluir,
}: {
  no: NoMapa;
  pasta: string;
  esquema: Esquema | null;
  md: MarkedModulo | null;
  resumo: Resumo | null;
  revalidarTick: number;
  selecionado: boolean;
  editando: boolean;
  manipulando: boolean;
  simplificado: boolean;
  destaque: boolean;
  buscaFoco: boolean;
  alvoSeta: boolean;
  aoIniciarArraste: (e: React.PointerEvent, id: string) => void;
  aoIniciarRedim: (e: React.PointerEvent, id: string, dir: DirecaoRedim) => void;
  aoIniciarSeta: (e: React.PointerEvent, id: string, lado: Lado) => void;
  aoDuploClique: (id: string) => void;
  aoEditar: (id: string) => void;
  aoAbrir: (no: NoMapa) => void;
  aoAbrirExterno?: (url: string) => void;
  aoMudarNo: (id: string, patch: Record<string, unknown>, imediato?: boolean) => void;
  aoSairEdicao: () => void;
  aoDuplicar: (id: string) => void;
  aoTrazerFrente: (id: string) => void;
  aoEnviarTras: (id: string) => void;
  aoExcluir: (id: string) => void;
}) {
  const editorMdRef = useRef<EditorMd | null>(null);
  const ehFormaSolida = no.type === "shape" && (no.fill ?? "soft") === "solid" && (no.shape ?? "rounded") !== "plain";
  const temaTick = useTemaTick(ehFormaSolida);

  const infoForma = useMemo(
    () => (no.type === "shape" ? coresForma(no, selecionado || editando) : {}),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [no, selecionado, editando, temaTick],
  );

  const estiloCor = useMemo((): CSSProperties | undefined => {
    if (no.type === "shape") return infoForma.estilo;
    if (!ehCorHex(no.color)) return undefined;
    const hex = no.color!.trim();
    if (no.type === "group") {
      return {
        borderColor: selecionado || editando ? undefined : `color-mix(in srgb, ${hex} 32%, var(--borda-forte))`,
        background: `color-mix(in srgb, ${hex} 5%, transparent)`,
      };
    }
    return {
      borderColor: selecionado || editando ? undefined : `color-mix(in srgb, ${hex} 36%, var(--borda-forte))`,
      background: `color-mix(in srgb, ${hex} 10%, var(--bg-elev))`,
    };
  }, [no.color, no.type, selecionado, editando, infoForma.estilo]);

  const classeCor = ehCorPaleta(no.color) ? ` cor-${no.color}` : "";
  const ehImagem = no.type === "file" && ehImagemArquivo(no.file);
  const podeAbrir = no.type === "file" || no.type === "doc" || no.type === "link";
  const temFoco = no.type === "text" || no.type === "file" || no.type === "doc" || no.type === "link";
  const rotuloAbrir = no.type === "doc" ? "Abrir documento ao lado (Ctrl+clique)"
    : no.type === "file" ? "Abrir arquivo ao lado (Ctrl+clique)"
      : "Abrir site ao lado (Ctrl+clique)";

  const tipoDoc = useMemo(
    () => (no.type === "doc" ? esquema?.tipos.find((t) => t.id === resumo?.tipo_id) ?? null : null),
    [no.type, esquema, resumo?.tipo_id],
  );
  const statusDocOpcao = useMemo(() => {
    if (no.type !== "doc" || !esquema || !resumo?.props) return null;
    const propStatus = esquema.propriedades.find((p) => p.especie === "status");
    if (!propStatus) return null;
    const val = resumo.props[propStatus.id];
    if (typeof val !== "string" || !val) return null;
    return opcoesDe(esquema, propStatus, resumo.tipo_id).find((o) => o.nome === val) ?? { nome: val };
  }, [no.type, esquema, resumo]);

  const tituloCabeca = no.type === "file"
    ? (no.label?.trim() || nomeDoArquivo(no.file) || "Arquivo")
    : no.type === "doc"
      ? (no.label?.trim() || resumo?.titulo || `#${no.doc}`)
      : no.type === "link"
        ? (no.label?.trim() || dominioDaUrl(no.url))
        : "";

  const classesForma = no.type === "shape"
    ? ` forma-${no.shape ?? "rounded"} preench-${no.fill ?? "soft"}`
    : "";

  const abrirUrlMd = useCallback(
    (url: string) => {
      aoAbrir({ id: no.id, type: "link", x: 0, y: 0, width: 0, height: 0, url });
    },
    [aoAbrir, no.id],
  );

  const ehTipoConhecido = no.type === "text" || no.type === "group" || no.type === "file" || no.type === "doc" || no.type === "link" || no.type === "shape";

  return (
    <div
      data-no-id={no.id}
      className={`mp-cartao tipo-${no.type}${classesForma}${ehImagem ? " eh-imagem" : ""}${classeCor}${selecionado ? " selecionado" : ""}${editando ? " editando" : ""}${manipulando ? " manipulando" : ""}${destaque ? " destaque" : ""}${buscaFoco ? " busca-foco" : ""}${alvoSeta ? " alvo-seta" : ""}`}
      style={{
        transform: `translate3d(${no.x}px, ${no.y}px, 0)`,
        width: no.width,
        height: no.height,
        ...estiloCor,
      }}
      onPointerDown={(e) => {
        if (editando) {
          e.stopPropagation();
          return;
        }
        if (e.button !== 0) return;
        // Ctrl+clique em cartão navegável: ação explícita de abrir ao lado
        if ((e.ctrlKey || e.metaKey) && podeAbrir) {
          e.stopPropagation();
          e.preventDefault();
          aoAbrir(no);
          return;
        }
        aoIniciarArraste(e, no.id);
      }}
      onDoubleClick={(e) => {
        e.stopPropagation();
        if (!editando && ehTipoConhecido) aoDuploClique(no.id);
      }}
      onContextMenu={menuDe(() => [
        temFoco && {
          rotulo: no.type === "text" ? "Abrir e editar em foco (duplo clique)" : "Ampliar em foco (duplo clique)",
          icone: <Eye size={14} />,
          ao: () => aoDuploClique(no.id),
        },
        ehTipoConhecido && {
          rotulo: no.type === "text"
            ? "Editar no cartão (F2)"
            : no.type === "group"
              ? "Renomear grupo (F2)"
              : no.type === "shape"
                ? "Editar texto da forma (F2)"
                : no.type === "link"
                  ? "Editar link (F2)"
                  : "Editar rótulo (F2)",
          icone: <Pencil size={14} />,
          ao: () => aoEditar(no.id),
        },
        podeAbrir && {
          rotulo: no.type === "doc" ? "Abrir documento ao lado" : no.type === "file" ? "Abrir arquivo ao lado" : "Abrir site ao lado",
          icone: <ExternalLink size={14} />,
          ao: () => aoAbrir(no),
        },
        no.type === "link" && !!aoAbrirExterno && {
          rotulo: "Abrir no navegador",
          icone: <Globe size={14} />,
          ao: () => aoAbrirExterno(no.url),
        },
        "sep",
        { rotulo: "Duplicar", icone: <Copy size={14} />, ao: () => aoDuplicar(no.id) },
        { rotulo: "Trazer para frente", icone: <ArrowUpToLine size={14} />, ao: () => aoTrazerFrente(no.id) },
        { rotulo: "Enviar para trás", icone: <ArrowDownToLine size={14} />, ao: () => aoEnviarTras(no.id) },
        "sep",
        { rotulo: "Excluir", icone: <Trash2 size={14} />, perigo: true, ao: () => aoExcluir(no.id) },
      ], { sozinho: !editando })}
    >
      {/* Tipo GROUP */}
      {no.type === "group" && (
        <div
          className="mp-grupo-cabeca"
          onDoubleClick={(e) => { e.stopPropagation(); aoEditar(no.id); }}
        >
          {editando ? (
            <InputInline
              inicial={no.label ?? ""}
              placeholder="Nome do grupo"
              aoSalvar={(v) => { aoMudarNo(no.id, { label: v || undefined }, true); aoSairEdicao(); }}
              aoCancelar={aoSairEdicao}
            />
          ) : (
            <span>{no.label?.trim() || "Grupo"}</span>
          )}
        </div>
      )}

      {/* Cabeçalho unificado para FILE, DOC e LINK */}
      {podeAbrir && !simplificado && (
        <div className={`mp-cabeca${ehImagem ? " discreto" : ""}`}>
          <span className="mp-cabeca-icone">
            {no.type === "file" && iconeDeArquivo(extensaoDoArquivo(no.file))}
            {no.type === "doc" && (tipoDoc?.icone ? <span title={tipoDoc.nome}>{tipoDoc.icone}</span> : <FileText size={14} strokeWidth={1.75} />)}
            {no.type === "link" && <Globe size={14} strokeWidth={1.75} />}
          </span>
          {editando && (no.type === "file" || no.type === "doc") ? (
            <InputInline
              className="mp-cabeca-input"
              inicial={no.label ?? ""}
              placeholder={no.type === "file" ? nomeDoArquivo(no.file) : resumo?.titulo ?? `#${no.doc}`}
              aoSalvar={(v) => { aoMudarNo(no.id, { label: v || undefined }, true); aoSairEdicao(); }}
              aoCancelar={aoSairEdicao}
            />
          ) : (
            <span className="mp-cabeca-rotulo" title={tituloCabeca}>{tituloCabeca}</span>
          )}
          {no.type === "doc" && !editando && (
            <span className="mp-cabeca-meta">
              {statusDocOpcao && <Etiqueta opcao={statusDocOpcao} status />}
              <span className="mp-doc-cod">#{no.doc}</span>
            </span>
          )}
          <button
            type="button"
            className="mp-btn-abrir"
            title={rotuloAbrir}
            aria-label={rotuloAbrir}
            onPointerDown={(e) => e.stopPropagation()}
            onClick={(e) => { e.stopPropagation(); aoAbrir(no); }}
          >
            <ExternalLink size={13} />
          </button>
        </div>
      )}

      {/* Modo simplificado (LOD quando zoom < 0.35) */}
      {simplificado && no.type !== "group" && no.type !== "shape" ? (
        <div className="mp-lod">{textoResumoLod(no, resumo)}</div>
      ) : (
        <>
          {/* Tipo TEXT */}
          {no.type === "text" && (
            editando ? (
              <div
                className="mp-editor-inline"
                onPointerDown={(e) => e.stopPropagation()}
                onKeyDown={(e) => {
                  if (e.key === "Escape") {
                    e.preventDefault();
                    e.stopPropagation();
                    aoSairEdicao();
                  }
                }}
              >
                <Suspense fallback={<div className="mp-corpo"><span className="mp-vazio-texto">Abrindo editor…</span></div>}>
                  <EditorMarkdown
                    inicial={no.text}
                    pasta={pasta}
                    oculto={false}
                    api={editorMdRef}
                    aoMudar={(textoNovo) => aoMudarNo(no.id, { text: textoNovo }, false)}
                    aoConflito={() => {}}
                    aoSair={aoSairEdicao}
                  />
                </Suspense>
              </div>
            ) : (
              <CorpoRolavel dep={no.text}>
                {no.text.trim() ? (
                  <MarkdownMapa texto={no.text} pasta={pasta} md={md} aoAbrirUrl={abrirUrlMd} />
                ) : (
                  <span className="mp-vazio-texto">Duplo clique para escrever ou F2 para editar aqui…</span>
                )}
              </CorpoRolavel>
            )
          )}

          {/* Tipo FILE */}
          {no.type === "file" && (
            <PreviaArquivo
              no={no}
              pasta={pasta}
              tituloCabeca={tituloCabeca}
              md={md}
              revalidarTick={revalidarTick}
              aoAbrirUrl={abrirUrlMd}
            />
          )}

          {/* Tipo DOC */}
          {no.type === "doc" && (
            <PreviaDoc
              no={no}
              pasta={pasta}
              tituloCabeca={tituloCabeca}
              resumo={resumo}
              md={md}
              aoAbrirUrl={abrirUrlMd}
            />
          )}

          {/* Tipo LINK */}
          {no.type === "link" && (
            <CorpoRolavel dep={`${no.url}|${no.text ?? ""}`}>
              {editando ? (
                <EditorLinkInline
                  no={no}
                  aoSalvar={(patch) => aoMudarNo(no.id, patch as Record<string, unknown>, true)}
                  aoSair={aoSairEdicao}
                />
              ) : (
                <>
                  <div className="mp-link-dominio">{dominioDaUrl(no.url)}</div>
                  <div className="mp-link-url" title={no.url}>{no.url}</div>
                  {no.text && <div className="mp-link-nota">{no.text}</div>}
                </>
              )}
            </CorpoRolavel>
          )}

          {/* Tipo SHAPE */}
          {no.type === "shape" && (
            <ConteudoForma
              no={no}
              selecionado={selecionado}
              editando={editando}
              fillSvg={infoForma.fillSvg}
              strokeSvg={infoForma.strokeSvg}
              aoMudarNo={aoMudarNo}
              aoSairEdicao={aoSairEdicao}
            />
          )}

          {/* Tipo desconhecido preservado intacto */}
          {!ehTipoConhecido && (
            <div className="mp-desconhecido">
              <strong>Tipo desconhecido</strong>
              <span>{String((no as { type: string }).type)}</span>
            </div>
          )}
        </>
      )}

      {/* Alças de puxar seta nos 4 lados */}
      {!editando && !simplificado && LADOS.map((lado) => (
        <div
          key={lado}
          className={`mp-alca-seta ${lado}`}
          title="Arraste para ligar ou criar um cartão conectado"
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.stopPropagation();
            aoIniciarSeta(e, no.id, lado);
          }}
        />
      ))}

      {/* Alças invisíveis de redimensionamento quando selecionado */}
      {selecionado && !editando && (
        <>
          {(["nw", "n", "ne", "e", "se", "s", "sw", "w"] as DirecaoRedim[]).map((dir) => (
            <div
              key={dir}
              className={`mp-redim ${dir}`}
              onPointerDown={(e) => {
                if (e.button !== 0) return;
                e.stopPropagation();
                aoIniciarRedim(e, no.id, dir);
              }}
            />
          ))}
        </>
      )}
    </div>
  );
});
