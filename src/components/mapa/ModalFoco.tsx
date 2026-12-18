import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { Check, Code2, ExternalLink, File, FileSpreadsheet, FileText, Film, Globe, Image as ImageIcon, Music, Pencil, X } from "lucide-react";
import { Esquema, opcoesDe, Resumo, urlDoArquivo } from "../../api";
import {
  dominioDaUrl,
  ehImagemArquivo,
  ehMarkdownArquivo,
  ehTextoPrevia,
  extensaoDoArquivo,
  juntarCaminho,
  NoArquivo,
  NoDoc,
  NoLink,
  NoMapa,
  nomeDoArquivo,
  pastaDoArquivo,
} from "../../mapa";
import { Etiqueta } from "../Valor";
import type { EditorMd } from "../EditorMarkdown";
import {
  carregarCorpoDoc,
  carregarTextoArquivo,
  chaveCacheDoc,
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

type MarkedModulo = typeof import("marked");

function iconeDoArquivo(ext: string) {
  const P = { size: 16, strokeWidth: 1.75 };
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif"].includes(ext)) return <ImageIcon {...P} />;
  if (["mp4", "webm", "mov", "m4v"].includes(ext)) return <Film {...P} />;
  if (["mp3", "wav", "ogg", "m4a", "flac"].includes(ext)) return <Music {...P} />;
  if (["xlsx", "xlsm", "xls", "ods", "csv", "tsv"].includes(ext)) return <FileSpreadsheet {...P} />;
  if (["md", "markdown", "pdf", "docx", "doc", "txt"].includes(ext)) return <FileText {...P} />;
  if (["json", "ts", "tsx", "js", "jsx", "rs", "py", "sql", "yaml", "yml", "toml", "html", "css"].includes(ext)) return <Code2 {...P} />;
  return <File {...P} />;
}

function ConteudoArquivoFoco({
  no,
  pasta,
  tituloTopo,
  md,
  revalidarTick,
  aoAbrirUrl,
}: {
  no: NoArquivo;
  pasta: string;
  tituloTopo: string;
  md: MarkedModulo | null;
  revalidarTick: number;
  aoAbrirUrl: (url: string) => void;
}) {
  const caminhoAbs = useMemo(() => juntarCaminho(pasta, no.file), [pasta, no.file]);
  const pastaArq = useMemo(() => pastaDoArquivo(caminhoAbs) || pasta, [caminhoAbs, pasta]);
  const ehImg = ehImagemArquivo(no.file);
  const ehMd = ehMarkdownArquivo(no.file);
  const ehTxt = ehTextoPrevia(no.file);
  const ext = extensaoDoArquivo(no.file);

  const [versaoImg, setVersaoImg] = useState<string | null>(() => obterVersaoArquivoEmCache(caminhoAbs) ?? null);
  const [conteudo, setConteudo] = useState<string | null>(() =>
    ehTxt ? obterArquivoEmCache(caminhoAbs) ?? null : null,
  );
  const [carregando, setCarregando] = useState(() => ehTxt && obterArquivoEmCache(caminhoAbs) === undefined);

  // Sempre revalida versão da imagem/SVG ao abrir o Foco ou ao detectar mudança
  useEffect(() => {
    if (!ehImg) return;
    let vivo = true;
    obterVersaoArquivo(caminhoAbs, true)
      .then((v) => {
        if (vivo) setVersaoImg(v);
      })
      .catch(() => {});
    return () => { vivo = false; };
  }, [caminhoAbs, ehImg, revalidarTick]);

  // Sempre revalida arquivos de texto/MD ao abrir o Foco ou ao detectar mudança
  useEffect(() => {
    if (!ehTxt) return;
    let vivo = true;
    if (obterArquivoEmCache(caminhoAbs) === undefined) setCarregando(true);
    carregarTextoArquivo(caminhoAbs, no.file, true)
      .then((t) => {
        if (vivo) {
          setConteudo(t);
          setCarregando(false);
        }
      })
      .catch(() => {
        if (vivo) {
          setConteudo("");
          setCarregando(false);
        }
      });
    return () => { vivo = false; };
  }, [caminhoAbs, no.file, ehTxt, revalidarTick]);

  const mdLimpo = useMemo(
    () => (ehMd && conteudo ? removerH1Duplicado(conteudo, tituloTopo) : ""),
    [ehMd, conteudo, tituloTopo],
  );

  if (ehImg) {
    const baseSrc = urlDoArquivo(caminhoAbs);
    const src = versaoImg ? `${baseSrc}&v=${encodeURIComponent(versaoImg)}` : baseSrc;
    return (
      <div className="mp-foco-img-wrap">
        <img
          className="mp-foco-img"
          src={src}
          alt={no.label || nomeDoArquivo(no.file)}
        />
      </div>
    );
  }

  if (ehTxt) {
    if (carregando) return <div className="mp-foco-vazio">Carregando arquivo…</div>;
    if (!conteudo) return <div className="mp-foco-vazio">Arquivo vazio ou indisponível.</div>;
    if (ehMd) {
      return (
        <div className="mp-foco-leitura">
          <MarkdownMapa texto={mdLimpo} pasta={pastaArq} md={md} className="mp-md-ampliado" aoAbrirUrl={aoAbrirUrl} />
        </div>
      );
    }
    return <pre className="mp-foco-codigo">{conteudo}</pre>;
  }

  return (
    <div className="mp-foco-generico">
      {iconeDoArquivo(ext)}
      <strong>{nomeDoArquivo(no.file)}</strong>
      <span className="mp-foco-sub">{no.file}</span>
      <span className="mp-foco-sub">Use "Abrir na outra metade" para visualizar este tipo de arquivo.</span>
    </div>
  );
}

function ConteudoDocFoco({
  no,
  pasta,
  tituloTopo,
  esquema,
  md,
  resumo,
  aoAbrirUrl,
}: {
  no: NoDoc;
  pasta: string;
  tituloTopo: string;
  esquema: Esquema | null;
  md: MarkedModulo | null;
  resumo: Resumo | null;
  aoAbrirUrl: (url: string) => void;
}) {
  const chave = chaveCacheDoc(no.doc, resumo);
  const [corpo, setCorpo] = useState<string | null>(() => (resumo ? obterDocEmCache(chave) ?? null : null));
  const [carregando, setCarregando] = useState(() => !!resumo && obterDocEmCache(chave) === undefined);
  const [statusDoc, setStatusDoc] = useState<"carregando" | "ok" | "ausente">(() => {
    if (resumo) return "ok";
    return obterStatusDoc(no.doc) ?? "carregando";
  });

  useEffect(() => {
    if (!resumo) {
      setCorpo(null);
      setCarregando(false);
      const salvo = obterStatusDoc(no.doc);
      if (salvo === "ausente") {
        setStatusDoc("ausente");
        return;
      }
      let vivo = true;
      verificarDocExiste(no.doc).then((st) => {
        if (vivo) setStatusDoc(st);
      });
      return () => { vivo = false; };
    }
    marcarDocStatus(no.doc, "ok");
    setStatusDoc("ok");
    const emCache = obterDocEmCache(chave);
    if (emCache !== undefined) {
      setCorpo(emCache);
      setCarregando(false);
      return;
    }
    let vivo = true;
    setCarregando(true);
    carregarCorpoDoc(resumo, chave)
      .then((c) => {
        if (vivo) {
          setCorpo(c);
          setCarregando(false);
        }
      })
      .catch(() => {
        if (vivo) {
          setCorpo("");
          setCarregando(false);
        }
      });
    return () => { vivo = false; };
  }, [no.doc, resumo, chave]);

  const tipo = useMemo(() => esquema?.tipos.find((t) => t.id === resumo?.tipo_id), [esquema, resumo?.tipo_id]);
  const statusOpcao = useMemo(() => {
    if (!esquema || !resumo?.props) return null;
    const propStatus = esquema.propriedades.find((p) => p.especie === "status");
    if (!propStatus) return null;
    const val = resumo.props[propStatus.id];
    if (typeof val !== "string" || !val) return null;
    return opcoesDe(esquema, propStatus, resumo.tipo_id).find((o) => o.nome === val) ?? { nome: val };
  }, [esquema, resumo]);

  const corpoLimpo = useMemo(
    () => (corpo ? removerH1Duplicado(corpo, resumo?.titulo || tituloTopo) : ""),
    [corpo, resumo?.titulo, tituloTopo],
  );

  if (!resumo) {
    return (
      <div className="mp-foco-vazio">
        {statusDoc === "ausente" ? `Documento #${no.doc} não encontrado.` : "Carregando documento…"}
      </div>
    );
  }

  return (
    <div className="mp-foco-leitura">
      <div className="mp-foco-doc-meta">
        {tipo && <span className="mp-foco-doc-tipo">{tipo.icone} {tipo.nome}</span>}
        <span className="mp-doc-cod">#{no.doc}</span>
        {statusOpcao && <Etiqueta opcao={statusOpcao} status />}
      </div>
      {carregando ? (
        <div className="mp-foco-vazio">Carregando conteúdo…</div>
      ) : corpoLimpo.trim() ? (
        <MarkdownMapa texto={corpoLimpo} pasta={pasta} md={md} className="mp-md-ampliado" aoAbrirUrl={aoAbrirUrl} />
      ) : (
        <div className="mp-foco-vazio">Documento sem texto no corpo.</div>
      )}
    </div>
  );
}

function ConteudoLinkFoco({
  no,
  editando,
  aoSalvar,
  aoSairEdicao,
  aoAbrirAoLado,
  aoAbrirExterno,
}: {
  no: NoLink;
  editando: boolean;
  aoSalvar: (patch: Partial<NoLink>) => void;
  aoSairEdicao: () => void;
  aoAbrirAoLado: () => void;
  aoAbrirExterno: () => void;
}) {
  const [url, setUrl] = useState(no.url);
  const [label, setLabel] = useState(no.label ?? "");
  const [text, setText] = useState(no.text ?? "");

  useEffect(() => {
    setUrl(no.url);
    setLabel(no.label ?? "");
    setText(no.text ?? "");
  }, [no.url, no.label, no.text, editando]);

  const salvar = () => {
    const u = url.trim();
    const limpa = u ? (/^https?:\/\/|^ftp:\/\/|^mailto:/i.test(u) ? u : `https://${u}`) : no.url;
    aoSalvar({
      url: limpa,
      label: label.trim() || undefined,
      text: text.trim() || undefined,
    });
    aoSairEdicao();
  };

  if (editando) {
    return (
      <div
        className="mp-foco-link-form"
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            aoSairEdicao();
          } else if (e.key === "Enter" && (!(e.target instanceof HTMLTextAreaElement) || e.ctrlKey || e.metaKey)) {
            e.preventDefault();
            salvar();
          }
        }}
      >
        <label>
          <span>Endereço (URL)</span>
          <input autoFocus value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://…" />
        </label>
        <label>
          <span>Título</span>
          <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Opcional" />
        </label>
        <label>
          <span>Nota</span>
          <textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="Nota opcional… (Ctrl+Enter salva)" rows={5} />
        </label>
        <div className="mp-foco-link-acoes">
          <button type="button" className="btn" onClick={aoSairEdicao}>Cancelar</button>
          <button type="button" className="btn primario" onClick={salvar}><Check size={14} /> Salvar</button>
        </div>
      </div>
    );
  }

  return (
    <div className="mp-foco-link">
      <div className="mp-foco-link-dominio">{dominioDaUrl(no.url)}</div>
      <a
        className="mp-foco-link-url"
        href={no.url}
        onClick={(e) => {
          e.preventDefault();
          aoAbrirExterno();
        }}
        title="Abrir no navegador"
      >
        {no.url}
      </a>
      {no.text?.trim() && <div className="mp-foco-link-nota">{no.text}</div>}
      <div className="mp-foco-link-acoes">
        <button type="button" className="btn primario" onClick={aoAbrirAoLado}>
          <ExternalLink size={14} /> Abrir na outra metade
        </button>
        <button type="button" className="btn" onClick={aoAbrirExterno}>
          <Globe size={14} /> Abrir no navegador
        </button>
      </div>
    </div>
  );
}

export function ModalFoco({
  no,
  pasta,
  esquema,
  md,
  resumo,
  revalidarTick,
  iniciarEditando = false,
  aoFechar,
  aoAbrirAoLado,
  aoAbrirExterno,
  aoMudarNo,
}: {
  no: NoMapa;
  pasta: string;
  esquema: Esquema | null;
  md: MarkedModulo | null;
  resumo: Resumo | null;
  revalidarTick: number;
  iniciarEditando?: boolean;
  aoFechar: () => void;
  aoAbrirAoLado: (no: NoMapa) => void;
  aoAbrirExterno: (url: string) => void;
  aoMudarNo: (id: string, patch: Record<string, unknown>, imediato?: boolean) => void;
}) {
  const modalRef = useRef<HTMLDivElement>(null);
  const editorMdRef = useRef<EditorMd | null>(null);
  const [editando, setEditando] = useState(!!iniciarEditando);

  // Guarda o elemento que tinha foco antes de abrir e devolve ao fechar
  useEffect(() => {
    const anterior = document.activeElement as HTMLElement | null;
    if (!iniciarEditando) modalRef.current?.focus({ preventScroll: true });
    return () => {
      anterior?.focus?.({ preventScroll: true });
    };
  }, [iniciarEditando]);

  // Esc fecha o modal (ou sai da edição se entrou em edição a partir do modo leitura)
  useEffect(() => {
    const aoTecla = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      e.stopImmediatePropagation();
      if (editando && !iniciarEditando) {
        setEditando(false);
        modalRef.current?.focus({ preventScroll: true });
      } else {
        aoFechar();
      }
    };
    window.addEventListener("keydown", aoTecla, true);
    return () => window.removeEventListener("keydown", aoTecla, true);
  }, [editando, iniciarEditando, aoFechar]);

  const tituloTopo = useMemo(() => {
    if (no.type === "text") {
      const primeira = no.text.split("\n").find((l) => l.trim()) ?? "";
      return primeira.replace(/^#+\s*/, "").trim() || "Cartão de texto";
    }
    if (no.type === "file") return no.label?.trim() || nomeDoArquivo(no.file) || "Arquivo";
    if (no.type === "doc") return no.label?.trim() || resumo?.titulo || `#${no.doc}`;
    if (no.type === "link") return no.label?.trim() || dominioDaUrl(no.url);
    return "Cartão";
  }, [no, resumo]);

  const abrirUrl = (url: string) => {
    aoAbrirAoLado({ id: no.id, type: "link", x: 0, y: 0, width: 0, height: 0, url });
  };

  const ehImagem = no.type === "file" && ehImagemArquivo(no.file);
  const tipoDoc = no.type === "doc" ? esquema?.tipos.find((t) => t.id === resumo?.tipo_id) : null;

  return (
    <div
      className="mp-foco-fundo"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) aoFechar();
      }}
      onPointerDown={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
    >
      <div
        ref={modalRef}
        className={`mp-foco-modal${ehImagem ? " eh-imagem" : ""}${no.type === "link" ? " compacto" : ""}`}
        role="dialog"
        aria-modal="true"
        aria-label={tituloTopo}
        tabIndex={-1}
      >
        <div className="mp-foco-topo">
          <span className="mp-foco-icone">
            {no.type === "file" && iconeDoArquivo(extensaoDoArquivo(no.file))}
            {no.type === "doc" && (tipoDoc?.icone ? <span>{tipoDoc.icone}</span> : <FileText size={16} strokeWidth={1.75} />)}
            {no.type === "link" && <Globe size={16} strokeWidth={1.75} />}
            {no.type === "text" && <FileText size={16} strokeWidth={1.75} />}
          </span>
          <span className="mp-foco-titulo" title={tituloTopo}>{tituloTopo}</span>
          <span style={{ flex: 1 }} />

          {no.type === "text" && (
            <button
              type="button"
              className={`btn${editando ? " primario" : ""}`}
              onClick={() => setEditando((v) => !v)}
            >
              {editando ? <><Check size={14} /> Concluir</> : <><Pencil size={14} /> Editar</>}
            </button>
          )}

          {no.type === "link" && !editando && (
            <button type="button" className="btn" onClick={() => setEditando(true)}>
              <Pencil size={14} /> Editar
            </button>
          )}

          {(no.type === "file" || no.type === "doc" || no.type === "link") && (
            <button
              type="button"
              className="btn"
              onClick={() => {
                aoAbrirAoLado(no);
                aoFechar();
              }}
            >
              <ExternalLink size={14} /> Abrir na outra metade
            </button>
          )}

          <button
            type="button"
            className="btn-icone"
            title="Fechar (Esc)"
            aria-label="Fechar"
            onClick={aoFechar}
          >
            <X size={16} />
          </button>
        </div>

        <div className={`mp-foco-corpo${editando && no.type === "text" ? " editando" : ""}`}>
          {no.type === "text" && (
            editando ? (
              <div className="mp-foco-editor">
                <Suspense fallback={<div className="mp-foco-vazio">Abrindo editor…</div>}>
                  <EditorMarkdown
                    inicial={no.text}
                    pasta={pasta}
                    oculto={false}
                    api={editorMdRef}
                    aoMudar={(textoNovo) => aoMudarNo(no.id, { text: textoNovo }, false)}
                    aoConflito={() => {}}
                    aoSair={() => {}}
                  />
                </Suspense>
              </div>
            ) : (
              <div className="mp-foco-leitura">
                {no.text.trim() ? (
                  <MarkdownMapa texto={no.text} pasta={pasta} md={md} className="mp-md-ampliado" aoAbrirUrl={abrirUrl} />
                ) : (
                  <div className="mp-foco-vazio">Cartão vazio. Clique em "Editar" para escrever.</div>
                )}
              </div>
            )
          )}

          {no.type === "file" && (
            <ConteudoArquivoFoco
              no={no}
              pasta={pasta}
              tituloTopo={tituloTopo}
              md={md}
              revalidarTick={revalidarTick}
              aoAbrirUrl={abrirUrl}
            />
          )}

          {no.type === "doc" && (
            <ConteudoDocFoco
              no={no}
              pasta={pasta}
              tituloTopo={tituloTopo}
              esquema={esquema}
              md={md}
              resumo={resumo}
              aoAbrirUrl={abrirUrl}
            />
          )}

          {no.type === "link" && (
            <ConteudoLinkFoco
              no={no}
              editando={editando}
              aoSalvar={(patch) => aoMudarNo(no.id, patch as Record<string, unknown>, true)}
              aoSairEdicao={() => setEditando(false)}
              aoAbrirAoLado={() => {
                aoAbrirAoLado(no);
                aoFechar();
              }}
              aoAbrirExterno={() => aoAbrirExterno(no.url)}
            />
          )}
        </div>
      </div>
    </div>
  );
}
