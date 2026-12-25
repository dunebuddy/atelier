// Visualizador unificado de diff do atelier: usado na janela de "Arquivos mudados" da equipe,
// no diff aberto no fio da conversa e no componente AntesDepois.
import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, ChevronDown, ChevronUp, Columns2, Rows3, UnfoldVertical, WrapText } from "lucide-react";
import {
  calcularDiffCompleto,
  dividirLinhas,
  parearLadoALado,
  segmentarLinhas,
  type DiffCompleto,
  type DiffConsolidado,
  type LinhaCompleta,
  type LinhaDiff,
  type VersaoDiff,
} from "./diff";
import { combinarSintaxeEIntra, destacarLinhas, linguagemDoArquivo, type TokenSintaxe } from "./sintaxeDiff";
import { Seletor } from "../Seletor";
import "./vistaDiff.css";

type ModoDiff = "lado-a-lado" | "unificado";

const CHAVE_MODO = "atelier.diff.modo";
const CHAVE_QUEBRA = "atelier.diff.quebra";
const LARGURA_MIN_LADO = 760;

function lerModo(): ModoDiff {
  try {
    const v = localStorage.getItem(CHAVE_MODO);
    if (v === "unificado" || v === "lado-a-lado") return v;
  } catch { /* modo privado / sem storage */ }
  return "lado-a-lado";
}

function gravarModo(m: ModoDiff) {
  try {
    localStorage.setItem(CHAVE_MODO, m);
    window.dispatchEvent(new CustomEvent("atelier:diff-modo", { detail: m }));
  } catch { /* sem storage */ }
}

function lerQuebra(padrao: boolean): boolean {
  try {
    const v = localStorage.getItem(CHAVE_QUEBRA);
    if (v === "1") return true;
    if (v === "0") return false;
  } catch { /* sem storage */ }
  return padrao;
}

function gravarQuebra(q: boolean) {
  try {
    localStorage.setItem(CHAVE_QUEBRA, q ? "1" : "0");
  } catch { /* sem storage */ }
}

function ConteudoLinha({ linha, sintaxe }: { linha: LinhaCompleta; sintaxe?: TokenSintaxe[] }) {
  const trechos = combinarSintaxeEIntra(linha.texto, sintaxe, linha.partes);
  if (!trechos.length) return <>{"\u200b"}</>;
  return (
    <>
      {trechos.map((t, i) =>
        t.mudou ? (
          <mark key={i} className={t.classe ? `vd-intra ${t.classe}` : "vd-intra"}>{t.texto}</mark>
        ) : t.classe ? (
          <span key={i} className={t.classe}>{t.texto}</span>
        ) : (
          <Fragment key={i}>{t.texto}</Fragment>
        ),
      )}
    </>
  );
}

interface PropsPainel {
  antes: string | null | undefined;
  depois: string;
  caminho?: string | null;
  linguagem?: string | null;
  versoes?: VersaoDiff[];
  /** controla o estado inicial de quebra de linha (ex.: texto corrido no AntesDepois) */
  quebraInicial?: boolean;
  /** esconde barra de alternância de modo quando usado em fallback empilhado */
  semBarra?: boolean;
  /** versão mais compacta para uso inline no fio da conversa ou em cartões */
  compacto?: boolean;
  /** ocupa toda a altura disponível (modal de Arquivos mudados) */
  modalCheio?: boolean;
  /** força modo externamente (usado nos sub-trechos do fallback) */
  modoForcado?: ModoDiff;
  quebraForcada?: boolean;
  /** diff já calculado pelo chamador (evita recalcular `calcularDiffCompleto` ao abrir) */
  diffCalculado?: DiffCompleto;
}

function PainelDiff({
  antes: antesProp,
  depois: depoisProp,
  caminho,
  linguagem: linguagemProp,
  versoes,
  quebraInicial,
  semBarra,
  compacto,
  modalCheio,
  modoForcado,
  quebraForcada,
  diffCalculado,
}: PropsPainel) {
  const temVersoes = !!(versoes && versoes.length > 2);
  const [idxDe, setIdxDe] = useState(0);
  const [idxAte, setIdxAte] = useState(() => (versoes && versoes.length > 1 ? versoes.length - 1 : 1));

  // Quando a lista de versões muda (ex.: outro arquivo ou nova edição), volta ao padrão Antes (v0) → Atual (vN)
  const totalVersoes = versoes?.length ?? 0;
  useEffect(() => {
    setIdxDe(0);
    setIdxAte(Math.max(1, totalVersoes - 1));
  }, [totalVersoes, caminho]);

  const antes = temVersoes ? versoes![Math.min(idxDe, versoes!.length - 2)].texto : antesProp;
  const depois = temVersoes ? (versoes![Math.min(Math.max(idxAte, idxDe + 1), versoes!.length - 1)].texto ?? "") : depoisProp;

  const [modoPref, setModoPref] = useState<ModoDiff>(lerModo);
  const [quebraLocal, setQuebraLocal] = useState<boolean>(() =>
    quebraInicial !== undefined ? quebraInicial : lerQuebra(false),
  );
  const [estreito, setEstreito] = useState(false);
  const [expandidos, setExpandidos] = useState<Set<number>>(() => new Set());
  const [blocoAtivo, setBlocoAtivo] = useState(0);

  const raizRef = useRef<HTMLDivElement>(null);
  const rolagemRef = useRef<HTMLDivElement>(null);

  // Sincroniza preferência de modo entre instâncias abertas
  useEffect(() => {
    const f = (e: Event) => {
      const m = (e as CustomEvent<ModoDiff>).detail;
      if (m === "lado-a-lado" || m === "unificado") setModoPref(m);
    };
    window.addEventListener("atelier:diff-modo", f);
    return () => window.removeEventListener("atelier:diff-modo", f);
  }, []);

  // Em janela/container estreito (< 760 px), cai automaticamente para unificado
  useEffect(() => {
    const el = raizRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const checar = (w: number) => {
      if (w > 0) setEstreito(w < LARGURA_MIN_LADO);
    };
    checar(el.getBoundingClientRect().width);
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) checar(entry.contentRect.width);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Reseta hunks expandidos e bloco ativo quando o conteúdo comparado muda
  useEffect(() => {
    setExpandidos(new Set());
    setBlocoAtivo(0);
  }, [antes, depois]);

  const modoEfetivo: ModoDiff = modoForcado ?? (estreito ? "unificado" : modoPref);
  const quebra = quebraForcada ?? quebraLocal;

  const usarPrecalculado = !temVersoes && diffCalculado != null;
  const diff = useMemo(
    () => (usarPrecalculado ? diffCalculado : calcularDiffCompleto(antes, depois)),
    [usarPrecalculado, diffCalculado, antes, depois],
  );
  const segmentos = useMemo(() => segmentarLinhas(diff.linhas, 3, expandidos), [diff.linhas, expandidos]);

  const lang = useMemo(() => linguagemProp ?? linguagemDoArquivo(caminho), [linguagemProp, caminho]);
  const sintaxeAntes = useMemo(
    () => (antes != null && lang ? destacarLinhas(dividirLinhas(antes), lang) : null),
    [antes, lang],
  );
  const sintaxeDepois = useMemo(
    () => (lang ? destacarLinhas(dividirLinhas(depois), lang) : null),
    [depois, lang],
  );

  const sintaxeDe = (l: LinhaCompleta): TokenSintaxe[] | undefined => {
    if (l.tipo === "-" && l.numAntes != null) return sintaxeAntes?.[l.numAntes - 1];
    if (l.tipo === "+" && l.numDepois != null) return sintaxeDepois?.[l.numDepois - 1];
    if (l.numDepois != null && sintaxeDepois) return sintaxeDepois[l.numDepois - 1];
    if (l.numAntes != null && sintaxeAntes) return sintaxeAntes[l.numAntes - 1];
    return undefined;
  };

  const escolherModo = (m: ModoDiff) => {
    setModoPref(m);
    gravarModo(m);
  };

  const alternarQuebra = () => {
    setQuebraLocal((q) => {
      const prox = !q;
      if (quebraInicial === undefined) gravarQuebra(prox);
      return prox;
    });
  };

  const totalBlocos = diff.blocos.length;
  const irParaBloco = (indice: number) => {
    if (!totalBlocos) return;
    const alvo = ((indice % totalBlocos) + totalBlocos) % totalBlocos;
    setBlocoAtivo(alvo);
    const el = rolagemRef.current?.querySelector<HTMLElement>(`[data-bloco="${alvo}"]`);
    el?.scrollIntoView({ behavior: "smooth", block: "center" });
  };

  const expandir = (inicio: number) => {
    setExpandidos((prev) => {
      const prox = new Set(prev);
      prox.add(inicio);
      return prox;
    });
  };

  const renderPulo = (inicio: number, quantidade: number, colSpan: number) => (
    <tr key={`pulo-${inicio}`} className="vd-pulo-linha">
      <td colSpan={colSpan}>
        <button type="button" className="vd-pulo-btn" onClick={() => expandir(inicio)}>
          <UnfoldVertical size={13} />
          Mostrar mais {quantidade} {quantidade === 1 ? "linha" : "linhas"}
        </button>
      </td>
    </tr>
  );

  const blocosMarcados = new Set<number>();

  return (
    <div
      ref={raizRef}
      className={`vd${quebra ? " quebra" : ""}${compacto ? " compacto" : ""}${modalCheio ? " modal-cheio" : ""}`}
      data-modo={modoEfetivo}
    >
      {!semBarra && (
        <div className="vd-barra">
          <div className="vd-grupo" role="group" aria-label="Modo de visualização do diff">
            <button
              type="button"
              className={`vd-modo-btn${modoEfetivo === "lado-a-lado" ? " ativo" : ""}`}
              disabled={estreito}
              title={estreito ? "Janela estreita: usando modo unificado" : "Lado a lado"}
              onClick={() => escolherModo("lado-a-lado")}
            >
              <Columns2 size={13} /> Lado a lado
            </button>
            <button
              type="button"
              className={`vd-modo-btn${modoEfetivo === "unificado" ? " ativo" : ""}`}
              title="Unificado (formato git)"
              onClick={() => escolherModo("unificado")}
            >
              <Rows3 size={13} /> Unificado
            </button>
          </div>

          {temVersoes && (
            <div className="vd-versoes" aria-label="Comparar versões">
              <Seletor
                aria-label="Versão inicial"
                value={idxDe}
                aoMudar={(x) => {
                  const v = Number(x);
                  setIdxDe(v);
                  if (v >= idxAte) setIdxAte(Math.min(versoes!.length - 1, v + 1));
                }}
              >
                {versoes!.slice(0, -1).map((v, i) => (
                  <option key={i} value={i}>{v.rotulo}</option>
                ))}
              </Seletor>
              <span>→</span>
              <Seletor
                aria-label="Versão final"
                value={idxAte}
                aoMudar={(x) => {
                  const v = Number(x);
                  setIdxAte(v);
                  if (v <= idxDe) setIdxDe(Math.max(0, v - 1));
                }}
              >
                {versoes!.slice(1).map((v, i) => (
                  <option key={i + 1} value={i + 1}>{v.rotulo}</option>
                ))}
              </Seletor>
            </div>
          )}

          <div className="vd-nav">
            {totalBlocos > 0 && (
              <>
                <span className="vd-ind" aria-live="polite">
                  {Math.min(blocoAtivo + 1, totalBlocos)} de {totalBlocos}
                </span>
                <button
                  type="button"
                  className="vd-btn"
                  title="Mudança anterior"
                  aria-label="Mudança anterior"
                  onClick={() => irParaBloco(blocoAtivo - 1)}
                >
                  <ChevronUp size={14} />
                </button>
                <button
                  type="button"
                  className="vd-btn"
                  title="Próxima mudança"
                  aria-label="Próxima mudança"
                  onClick={() => irParaBloco(blocoAtivo + 1)}
                >
                  <ChevronDown size={14} />
                </button>
              </>
            )}
            <button
              type="button"
              className={`vd-btn${quebra ? " ativo" : ""}`}
              aria-pressed={quebra}
              title={quebra ? "Desligar quebra de linha" : "Quebrar linhas longas"}
              onClick={alternarQuebra}
            >
              <WrapText size={13} />
              {!compacto && <span>Quebrar</span>}
            </button>
          </div>
        </div>
      )}

      <div ref={rolagemRef} className="vd-rolagem">
        {diff.vazio ? (
          <p className="vd-vazio">Mudou, mas não é texto (ou é grande demais para mostrar aqui).</p>
        ) : diff.mais === 0 && diff.menos === 0 ? (
          <p className="vd-vazio">Sem diferenças entre as versões selecionadas.</p>
        ) : modoEfetivo === "lado-a-lado" ? (
          <table className={`vd-tabela vd-lado${quebra ? "" : " sem-quebra"}`}>
            <colgroup>
              <col style={{ width: 44 }} />
              <col className="vd-col-cod" />
              <col style={{ width: 44 }} />
              <col className="vd-col-cod" />
            </colgroup>
            <tbody>
              {segmentos.map((seg) => {
                if (seg.tipo === "oculto") return renderPulo(seg.inicio, seg.quantidade, 4);
                const pares = parearLadoALado(diff.linhas.slice(seg.inicio, seg.fim));
                return pares.map((par, k) => {
                  const primeiroDoBloco = par.bloco !== null && !blocosMarcados.has(par.bloco);
                  if (primeiroDoBloco && par.bloco !== null) blocosMarcados.add(par.bloco);
                  const ativo = totalBlocos > 0 && par.bloco === blocoAtivo;
                  const clsEsq = par.esq == null ? "vd-oco" : par.esq.tipo === "-" ? "vd-menos" : "";
                  const clsDir = par.dir == null ? "vd-oco" : par.dir.tipo === "+" ? "vd-mais" : "";
                  return (
                    <tr
                      key={`${seg.inicio}-${k}`}
                      data-bloco={primeiroDoBloco ? par.bloco! : undefined}
                      className={ativo ? "vd-bloco-ativo" : undefined}
                    >
                      <td className={`vd-num${par.esq?.tipo === "-" ? " vd-menos-num" : par.esq == null ? " vd-oco" : ""}`}>
                        {par.esq?.numAntes ?? ""}
                      </td>
                      <td className={`vd-cod ${clsEsq}`}>
                        {par.esq && <ConteudoLinha linha={par.esq} sintaxe={sintaxeDe(par.esq)} />}
                      </td>
                      <td className={`vd-num vd-meio${par.dir?.tipo === "+" ? " vd-mais-num" : par.dir == null ? " vd-oco" : ""}`}>
                        {par.dir?.numDepois ?? ""}
                      </td>
                      <td className={`vd-cod ${clsDir}`}>
                        {par.dir && <ConteudoLinha linha={par.dir} sintaxe={sintaxeDe(par.dir)} />}
                      </td>
                    </tr>
                  );
                });
              })}
            </tbody>
          </table>
        ) : (
          <table className={`vd-tabela vd-unif${quebra ? "" : " sem-quebra"}`}>
            <colgroup>
              <col style={{ width: 44 }} />
              <col style={{ width: 44 }} />
              <col style={{ width: 18 }} />
              <col />
            </colgroup>
            <tbody>
              {segmentos.map((seg) => {
                if (seg.tipo === "oculto") return renderPulo(seg.inicio, seg.quantidade, 4);
                return diff.linhas.slice(seg.inicio, seg.fim).map((l, k) => {
                  const primeiroDoBloco = l.bloco !== null && !blocosMarcados.has(l.bloco);
                  if (primeiroDoBloco && l.bloco !== null) blocosMarcados.add(l.bloco);
                  const ativo = totalBlocos > 0 && l.bloco === blocoAtivo;
                  const clsLinha = l.tipo === "+" ? "vd-mais" : l.tipo === "-" ? "vd-menos" : "";
                  const clsNum = l.tipo === "+" ? " vd-mais-num" : l.tipo === "-" ? " vd-menos-num" : "";
                  return (
                    <tr
                      key={`${seg.inicio}-${k}`}
                      data-bloco={primeiroDoBloco ? l.bloco! : undefined}
                      className={`${clsLinha}${ativo ? " vd-bloco-ativo" : ""}`.trim() || undefined}
                    >
                      <td className={`vd-num${clsNum}`}>{l.numAntes ?? ""}</td>
                      <td className={`vd-num${clsNum}`}>{l.numDepois ?? ""}</td>
                      <td className={`vd-sinal${l.tipo === "+" ? " mais" : l.tipo === "-" ? " menos" : ""}`}>
                        {l.tipo === "-" ? "−" : l.tipo === "+" ? "+" : " "}
                      </td>
                      <td className="vd-cod">
                        <ConteudoLinha linha={l} sintaxe={sintaxeDe(l)} />
                      </td>
                    </tr>
                  );
                });
              })}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}

/**
 * Vista principal de diff: aceita ou um `DiffConsolidado` (com suporte a seletor de versões e fallback
 * discreto quando não deu para reconstruir o arquivo inteiro) ou um par simples `antes` / `depois`.
 */
export function VistaDiff({
  consolidado,
  antes,
  depois,
  caminho,
  linguagem,
  quebraInicial,
  compacto,
  modalCheio,
  diffCalculado,
}: {
  consolidado?: DiffConsolidado;
  antes?: string | null;
  depois?: string;
  caminho?: string | null;
  linguagem?: string | null;
  quebraInicial?: boolean;
  compacto?: boolean;
  modalCheio?: boolean;
  diffCalculado?: DiffCompleto;
}) {
  const [modoFallback, setModoFallback] = useState<ModoDiff>(lerModo);
  const [quebraFallback, setQuebraFallback] = useState<boolean>(() =>
    quebraInicial !== undefined ? quebraInicial : lerQuebra(false),
  );
  const [estreitoFallback, setEstreitoFallback] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);

  const ehFallback = !!(consolidado && !consolidado.consolidado);

  useEffect(() => {
    if (!ehFallback) return;
    const el = wrapRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const checar = (w: number) => {
      if (w > 0) setEstreitoFallback(w < LARGURA_MIN_LADO);
    };
    checar(el.getBoundingClientRect().width);
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) checar(entry.contentRect.width);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [ehFallback]);

  if (ehFallback && consolidado) {
    const modoAtual: ModoDiff = estreitoFallback ? "unificado" : modoFallback;
    return (
      <div ref={wrapRef} className={`vd${modalCheio ? " modal-cheio" : ""}${compacto ? " compacto" : ""}`}>
        <div className="vd-barra">
          <div className="vd-grupo" role="group" aria-label="Modo de visualização do diff">
            <button
              type="button"
              className={`vd-modo-btn${modoAtual === "lado-a-lado" ? " ativo" : ""}`}
              disabled={estreitoFallback}
              onClick={() => { setModoFallback("lado-a-lado"); gravarModo("lado-a-lado"); }}
            >
              <Columns2 size={13} /> Lado a lado
            </button>
            <button
              type="button"
              className={`vd-modo-btn${modoAtual === "unificado" ? " ativo" : ""}`}
              onClick={() => { setModoFallback("unificado"); gravarModo("unificado"); }}
            >
              <Rows3 size={13} /> Unificado
            </button>
          </div>
          <div className="vd-nav">
            <button
              type="button"
              className={`vd-btn${quebraFallback ? " ativo" : ""}`}
              aria-pressed={quebraFallback}
              onClick={() => {
                setQuebraFallback((q) => {
                  const prox = !q;
                  if (quebraInicial === undefined) gravarQuebra(prox);
                  return prox;
                });
              }}
            >
              <WrapText size={13} />
              <span>Quebrar</span>
            </button>
          </div>
        </div>
        {consolidado.aviso && (
          <div className="vd-aviso" role="status">
            <AlertCircle size={14} />
            <span>{consolidado.aviso}</span>
          </div>
        )}
        <div className="vd-trechos">
          {consolidado.trechos.map((t, i) => (
            <div key={i} className="vd-trecho-caixa">
              <div className="vd-trecho-rotulo">
                Trecho {i + 1} de {consolidado.trechos.length}
                {t.incerto ? " · alterado por comando" : ""}
              </div>
              <PainelDiff
                antes={t.antes}
                depois={t.depois}
                caminho={caminho}
                linguagem={linguagem}
                semBarra
                modoForcado={modoAtual}
                quebraForcada={quebraFallback}
              />
            </div>
          ))}
        </div>
      </div>
    );
  }

  return (
    <PainelDiff
      antes={consolidado ? consolidado.antes : antes}
      depois={consolidado ? consolidado.depois : (depois ?? "")}
      caminho={caminho}
      linguagem={linguagem}
      versoes={consolidado?.versoes}
      quebraInicial={quebraInicial}
      compacto={compacto}
      modalCheio={modalCheio}
      diffCalculado={consolidado ? undefined : diffCalculado}
    />
  );
}

/** Compatibilidade legada: renderiza uma lista simples de `LinhaDiff`. */
export function Diff({ linhas, quebra }: { linhas: LinhaDiff[]; /** texto corrido: a linha comprida quebra */ quebra?: boolean }) {
  return (
    <pre className={`cv-diff${quebra ? " quebra" : ""}`}>
      {linhas.map((l, i) => l.tipo === "…"
        ? <div key={i} className="pulo">⋯</div>
        : <div key={i} className={l.tipo === "+" ? "mais" : l.tipo === "-" ? "menos" : ""}><span>{l.tipo}</span>{l.texto}</div>)}
    </pre>
  );
}

export function Stat({ mais, menos }: { mais: number; menos: number }) {
  return <span className="cv-diffstat">{mais > 0 && <b className="mais">+{mais}</b>} {menos > 0 && <b className="menos">−{menos}</b>}</span>;
}
