// Configurações → Esta máquina → Atualizações:
// versão atual, aviso automático, verificação manual e histórico de releases do GitHub (com cache em memória).
import { Fragment, useCallback, useEffect, useState } from "react";
import { ChevronDown, ChevronRight, Download, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { abrirNoNavegador, type Preferencias } from "../../api";
import { Interruptor } from "../Automacao";
import { procurarAtualizacao } from "../Atualizacao";
import { BlocoConfig, LinhaConfig } from "./Estrutura";

const URL_RELEASES_API = "https://api.github.com/repos/dunebuddy/atelier/releases?per_page=10";
const URL_RELEASES_WEB = "https://github.com/dunebuddy/atelier/releases";

interface ReleaseGithub {
  id: number;
  tag_name: string;
  name: string | null;
  body: string | null;
  published_at: string | null;
  html_url: string;
  prerelease?: boolean;
  draft?: boolean;
}

/** Cache em memória da sessão para não refazer a chamada a cada visita à aba. */
let cacheReleases: ReleaseGithub[] | null = null;

function normalizarTag(tag: string): string {
  return tag.trim().replace(/^v/i, "");
}

function formatarDataPtBr(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleDateString("pt-BR", { day: "2-digit", month: "short", year: "numeric" });
}

/** Formatação inline simples: **negrito** e `código`. */
function TextoInline({ texto }: { texto: string }) {
  const partes = texto.split(/(\*\*[^*]+\*\*|`[^`]+`)/g);
  return (
    <>
      {partes.map((p, i) => {
        if (p.startsWith("**") && p.endsWith("**") && p.length > 4) {
          return <strong key={i}>{p.slice(2, -2)}</strong>;
        }
        if (p.startsWith("`") && p.endsWith("`") && p.length > 2) {
          return <code key={i}>{p.slice(1, -1)}</code>;
        }
        return <Fragment key={i}>{p}</Fragment>;
      })}
    </>
  );
}

/** Renderizador enxuto e seguro para notas de release do GitHub. */
function NotasRelease({ corpo }: { corpo: string }) {
  const blocos = corpo.trim().split(/\n\s*\n/).filter(Boolean);
  return (
    <div className="cfg-rel-notas">
      {blocos.map((bloco, i) => {
        const linhas = bloco.split("\n").map((l) => l.trimEnd()).filter((l) => l.trim().length > 0);
        if (linhas.length === 0) return null;

        // Bloco de título (## / ###) possivelmente seguido por lista/parágrafo
        const cabeca = linhas[0].match(/^#{1,4}\s+(.+)$/);
        const titulo = cabeca ? cabeca[1].trim() : null;
        const resto = titulo ? linhas.slice(1) : linhas;

        const ehLista = resto.length > 0 && resto.every((l) => /^\s*[-*•]\s+/.test(l));
        return (
          <div key={i} className="cfg-rel-bloco">
            {titulo && <div className="cfg-rel-subtitulo">{titulo}</div>}
            {ehLista ? (
              <ul>
                {resto.map((l, k) => (
                  <li key={k}><TextoInline texto={l.replace(/^\s*[-*•]\s+/, "")} /></li>
                ))}
              </ul>
            ) : resto.length > 0 ? (
              <p>
                {resto.map((l, k) => (
                  <Fragment key={k}>
                    {k > 0 && <br />}
                    <TextoInline texto={l} />
                  </Fragment>
                ))}
              </p>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

function ehNotaLonga(corpo: string): boolean {
  const limpo = corpo.trim();
  return limpo.length > 240 || limpo.split("\n").length > 4;
}

function resumoCurto(corpo: string): string {
  const linhas = corpo
    .trim()
    .split("\n")
    .map((l) => l.replace(/^#{1,4}\s+/, "").replace(/^\s*[-*•]\s+/, "").trim())
    .filter(Boolean);
  const texto = linhas.slice(0, 2).join(" · ");
  return texto.length > 180 ? `${texto.slice(0, 177)}…` : texto;
}

export function SecaoAtualizacoes({
  prefs,
  mudar,
}: {
  prefs: Preferencias | null;
  mudar: (d: Partial<Preferencias>) => void;
}) {
  const [releases, setReleases] = useState<ReleaseGithub[] | null>(cacheReleases);
  const [carregando, setCarregando] = useState(cacheReleases === null);
  const [erro, setErro] = useState<string | null>(null);
  const [verificadoAgora, setVerificadoAgora] = useState(false);
  const [abertas, setAbertas] = useState<Record<number, boolean>>({});

  const buscarReleases = useCallback(async (forcar = false) => {
    if (!forcar && cacheReleases) {
      setReleases(cacheReleases);
      setCarregando(false);
      setErro(null);
      return;
    }
    setCarregando(true);
    setErro(null);
    try {
      const r = await fetch(URL_RELEASES_API, {
        headers: { Accept: "application/vnd.github+json" },
      });
      if (!r.ok) {
        throw new Error(r.status === 403 ? "Limite de consultas ao GitHub atingido no momento." : `GitHub respondeu ${r.status}.`);
      }
      const dados = (await r.json()) as ReleaseGithub[];
      const publicadas = dados.filter((x) => !x.draft);
      cacheReleases = publicadas;
      setReleases(publicadas);
    } catch (e) {
      const msg = e instanceof Error ? e.message : "Não foi possível consultar o GitHub.";
      setErro(msg);
    } finally {
      setCarregando(false);
    }
  }, []);

  useEffect(() => {
    buscarReleases(false);
  }, [buscarReleases]);

  const ultima = releases?.[0] ?? null;
  const versaoAtual = normalizarTag(__VERSAO__);
  const versaoUltima = ultima ? normalizarTag(ultima.tag_name) : null;
  const haNova = versaoUltima != null && versaoUltima !== versaoAtual;

  const verificarAgora = () => {
    setVerificadoAgora(true);
    procurarAtualizacao();
    buscarReleases(true);
  };

  const alternarNota = (id: number) => {
    setAbertas((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  return (
    <>
      <BlocoConfig
        titulo="Versão instalada e verificação"
        alvo="Atualização"
        semPreenchimento
      >
        <LinhaConfig
          rotulo={
            <span className="cfg-att-versao">
              <span>atelier v{__VERSAO__}</span>
              {ultima && (
                haNova ? (
                  <span className="tag cor-blue">v{versaoUltima} disponível</span>
                ) : (
                  <span className="tag cor-green">Atualizado</span>
                )
              )}
            </span>
          }
          descricao={
            verificadoAgora
              ? "Verificação disparada. Se houver atualização instalável, o aviso aparecerá no app."
              : haNova
                ? `A versão ${ultima?.tag_name} já foi publicada no GitHub.`
                : "Só instala quando você mandar; seus dados e bancadas continuam no mesmo lugar."
          }
        >
          <button type="button" className="btn primario" onClick={verificarAgora} disabled={carregando}>
            {carregando ? <Loader2 size={14} className="girando" /> : <Download size={14} />}
            {" "}Verificar agora
          </button>
        </LinhaConfig>

        {prefs && (
          <LinhaConfig
            rotulo="Avisar quando houver versão nova"
            descricao="Verifica ao abrir o atelier e avisa no sininho quando uma versão mais nova sair."
          >
            <Interruptor
              ligado={prefs.atualizacao?.avisar ?? true}
              aoMudar={(v) => mudar({ atualizacao: { avisar: v } })}
            />
          </LinhaConfig>
        )}
      </BlocoConfig>

      <BlocoConfig
        titulo="Histórico de versões recentes"
        descricao="Últimas versões publicadas em github.com/dunebuddy/atelier/releases."
        alvo="Histórico de versões"
        acoes={
          <>
            <button
              type="button"
              className="btn"
              onClick={() => buscarReleases(true)}
              disabled={carregando}
              title="Atualizar histórico do GitHub"
            >
              <RefreshCw size={13} className={carregando ? "girando" : ""} /> Atualizar lista
            </button>
            <button type="button" className="btn" onClick={() => abrirNoNavegador(URL_RELEASES_WEB)}>
              <ExternalLink size={13} /> Ver no GitHub
            </button>
          </>
        }
      >
        {carregando && !releases && (
          <div className="cfg-rel-estado">
            <Loader2 size={15} className="girando" />
            <span>Buscando releases recentes no GitHub…</span>
          </div>
        )}

        {erro && !releases && (
          <div className="cfg-rel-erro">
            <p className="dica" style={{ margin: 0 }}>
              Não foi possível carregar o histórico agora ({erro}). Você pode conferir diretamente no GitHub.
            </p>
            <div className="cfg-acoes">
              <button type="button" className="btn" onClick={() => buscarReleases(true)}>
                <RefreshCw size={13} /> Tentar novamente
              </button>
              <button type="button" className="btn" onClick={() => abrirNoNavegador(URL_RELEASES_WEB)}>
                <ExternalLink size={13} /> Abrir releases no GitHub
              </button>
            </div>
          </div>
        )}

        {releases && releases.length === 0 && (
          <p className="dica" style={{ margin: 0 }}>Nenhuma release encontrada.</p>
        )}

        {releases && releases.length > 0 && (
          <div className="cfg-rel-lista">
            {releases.map((r, idx) => {
              const tagNorm = normalizarTag(r.tag_name);
              const ehInstalada = tagNorm === versaoAtual;
              const corpo = (r.body ?? "").trim();
              const longa = corpo.length > 0 && ehNotaLonga(corpo);
              const expandida = abertas[r.id] ?? (!longa || idx === 0);
              const data = formatarDataPtBr(r.published_at);

              return (
                <article key={r.id} className={`cfg-rel-item${ehInstalada ? " atual" : ""}`}>
                  <header className="cfg-rel-cabeca">
                    <div className="cfg-rel-ident">
                      <strong className="cfg-rel-tag">{r.tag_name}</strong>
                      {ehInstalada && <span className="tag cor-green">instalada</span>}
                      {!ehInstalada && idx === 0 && <span className="tag cor-blue">mais recente</span>}
                      {r.prerelease && <span className="tag cor-yellow">pré-lançamento</span>}
                      {r.name && normalizarTag(r.name) !== tagNorm && r.name !== r.tag_name && (
                        <span className="cfg-rel-titulo">{r.name}</span>
                      )}
                    </div>
                    <div className="cfg-rel-meta">
                      {data && <span className="cfg-rel-data">{data}</span>}
                      <button
                        type="button"
                        className="btn-icone"
                        title={`Abrir ${r.tag_name} no GitHub`}
                        aria-label={`Abrir ${r.tag_name} no GitHub`}
                        onClick={() => abrirNoNavegador(r.html_url)}
                      >
                        <ExternalLink size={13} />
                      </button>
                    </div>
                  </header>

                  {corpo ? (
                    expandida ? (
                      <NotasRelease corpo={corpo} />
                    ) : (
                      <p className="cfg-rel-resumo">{resumoCurto(corpo)}</p>
                    )
                  ) : (
                    <p className="cfg-rel-resumo">Sem notas de lançamento.</p>
                  )}

                  {longa && (
                    <button
                      type="button"
                      className="cfg-rel-toggle"
                      aria-expanded={expandida}
                      onClick={() => alternarNota(r.id)}
                    >
                      {expandida ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                      <span>{expandida ? "Recolher notas" : "Ver notas completas"}</span>
                    </button>
                  )}
                </article>
              );
            })}
          </div>
        )}
      </BlocoConfig>
    </>
  );
}
