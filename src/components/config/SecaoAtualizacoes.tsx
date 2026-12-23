// Configurações → Esta máquina → Atualizações:
// versão atual, aviso automático, verificação manual, instalação direta («Atualizar para vX.Y.Z») e histórico de
// releases do GitHub (com cache em memória) e escolha do canal de atualizações (Estável ou Release Candidate, issue #152;
// o canal é desta máquina: não sincroniza com os outros PCs).
// A oferta de versão (selo e botão «Atualizar para vX.Y.Z») vem SÓ do `check()` do atualizador do Tauri: a lista do GitHub
// é histórico e changelog, nunca oferta (pode ter versão velha ou release sem instalador desta plataforma).
import { Fragment, useCallback, useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, Download, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { abrirNoNavegador, api, type Preferencias } from "../../api";
import { Interruptor } from "../Automacao";
import { atualizarAgora, procurarAtualizacao, trocarCanalAtualizacao, useEstadoAtualizacao, verificarAtualizacaoSeNecessario } from "../Atualizacao";
import { CANAL_PADRAO, ehPrerelease, releaseElegivelMaisNova, rotuloProgresso, type CanalAtualizacao } from "../../atualizador";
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

/** O catálogo de canais vem do núcleo (`GET /api/atualizacao/canal`); se a API não responder, a tela ainda mostra os dois de hoje. */
const CANAIS_RESERVA: CanalAtualizacao[] = [
  { id: "release", nome: "Estável", descricao: "Recebe só versões finais, já validadas.", endpoint: "", prerelease: false },
  { id: "rc", nome: "Release Candidate (RC)", descricao: "Recebe os pré-lançamentos (vX.Y.Z-rc.N) para testar antes, além das versões finais promovidas.", endpoint: "", prerelease: true },
];

/** `rc-latest` é só a release que guarda o manifesto do canal RC: não é versão do app e não entra no histórico. */
const TAG_MANIFESTO_RC = "rc-latest";

/** O selo discreto de pré-lançamento (Release Candidate). */
function SeloRc({ titulo = "Pré-lançamento (Release Candidate)" }: { titulo?: string }) {
  return <span className="tag cor-yellow cfg-selo-rc" title={titulo}>RC</span>;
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
  const { canal, versao: versaoAchada, prerelease: achadaEhRc, progresso, indeterminado, verificando, verificadoEm, erro: erroVerificacao } = useEstadoAtualizacao();
  const [canais, setCanais] = useState<CanalAtualizacao[]>(CANAIS_RESERVA);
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
      const publicadas = dados.filter((x) => !x.draft && x.tag_name !== TAG_MANIFESTO_RC);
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

  useEffect(() => {
    let vivo = true;
    api.canalAtualizacao().then((r) => { if (vivo && r.canais.length > 0) setCanais(r.canais); }).catch(() => { /* fica o catálogo de reserva */ });
    return () => { vivo = false; };
  }, []);

  // ao abrir a seção, confere de verdade (o `check()` do Tauri) se ainda ninguém conferiu
  useEffect(() => {
    verificarAtualizacaoSeNecessario();
  }, []);

  const versaoAtual = normalizarTag(__VERSAO__);
  // a versão que o botão principal instala: só a que o atualizador do Tauri achou para esta plataforma
  const versaoNova = versaoAchada != null && normalizarTag(versaoAchada) !== versaoAtual ? normalizarTag(versaoAchada) : null;
  const instalando = progresso !== null;
  const ocupado = verificando || instalando;
  const instaladaEhRc = ehPrerelease(__VERSAO__);
  // o histórico do GitHub só serve de gatilho: se mostra release elegível mais nova e o atualizador está sem oferta, procura de
  // verdade (`check()`), no máximo uma vez por (canal, tag) para nunca entrar em loop se o instalador da plataforma ainda não saiu
  const gatilhos = useRef<Set<string>>(new Set());
  useEffect(() => {
    if (!releases || versaoNova || verificando || instalando) return;
    // só a primeira (a mais nova) elegível: quem está mais de uma versão atrás não dispara uma checagem por release intermediária
    const nova = releases.find((r) => releaseElegivelMaisNova(r, versaoAtual, canal));
    if (!nova) return;
    const chave = `${canal}:${nova.tag_name}`;
    if (gatilhos.current.has(chave)) return;
    gatilhos.current.add(chave);
    verificarAtualizacaoSeNecessario({ forcar: true });
  }, [releases, canal, versaoAtual, versaoNova, verificando, instalando]);
  // o `cacheReleases` vem de uma visita anterior: se o botão já oferece uma versão que o histórico não tem, busca de novo (uma vez por versão)
  const refeitas = useRef<Set<string>>(new Set());
  useEffect(() => {
    if (!versaoNova || !releases || carregando) return;
    if (releases.some((r) => normalizarTag(r.tag_name) === versaoNova)) return;
    if (refeitas.current.has(versaoNova)) return;
    refeitas.current.add(versaoNova);
    void buscarReleases(true);
  }, [versaoNova, releases, carregando, buscarReleases]);
  const nomeDoCanal = canais.find((c) => c.id === canal)?.nome ?? canal;

  const verificarAgora = () => {
    procurarAtualizacao();
    buscarReleases(true);
  };
  const atualizarLista = () => {
    void buscarReleases(true);
    if (!versaoNova && !ocupado) verificarAtualizacaoSeNecessario({ forcar: true });
  };
  const hora = verificadoEm ? new Date(verificadoEm).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" }) : null;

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
              {instaladaEhRc && <SeloRc titulo="Você está numa versão de pré-lançamento (Release Candidate)" />}
              {versaoNova ? (
                <span className="tag cor-blue">v{versaoNova} disponível{achadaEhRc && " · RC"}</span>
              ) : !verificando && verificadoEm !== null && !erroVerificacao ? (
                <span className="tag cor-green">Atualizado</span>
              ) : null}
            </span>
          }
          descricao={
            instalando
              ? progresso < 100
                ? `${rotuloProgresso(progresso, indeterminado).replace("Baixando…", `Baixando a v${versaoNova ?? ""}…`)}`
                : "Instalando… Se demorar, o antivírus pode estar conferindo o instalador: espere, não precisa clicar de novo."
              : verificando
                ? "Procurando atualização…"
                : versaoNova
                  ? `A v${versaoNova} está pronta para instalar. O app reinicia sozinho no fim; seus dados e workspaces ficam onde estão.`
                  : erroVerificacao
                    ? `Não consegui procurar atualização agora (${erroVerificacao}).`
                    : `Só instala quando você mandar; seus dados e workspaces continuam no mesmo lugar. Canal: ${nomeDoCanal}.${hora ? ` Verificado às ${hora}.` : ""}`
          }
        >
          {versaoNova ? (
            <span className="cfg-att-acoes">
              <button type="button" className="btn primario" onClick={() => void atualizarAgora()} disabled={ocupado}>
                {ocupado ? <Loader2 size={14} className="girando" /> : <Download size={14} />}
                {" "}{instalando ? rotuloProgresso(progresso, indeterminado) : `Atualizar para v${versaoNova}${achadaEhRc ? " (RC)" : ""}`}
              </button>
              <button
                type="button"
                className="btn-icone"
                onClick={verificarAgora}
                disabled={ocupado || carregando}
                title="Verificar novamente"
                aria-label="Verificar novamente"
              >
                <RefreshCw size={14} className={verificando ? "girando" : ""} />
              </button>
            </span>
          ) : (
            <button type="button" className="btn primario" onClick={verificarAgora} disabled={verificando}>
              {verificando ? <Loader2 size={14} className="girando" /> : <Download size={14} />}
              {" "}Verificar agora
            </button>
          )}
        </LinhaConfig>
        {instalando && (
          <div
            className={`cfg-att-barra${indeterminado ? " indeterminada" : ""}`}
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={indeterminado ? undefined : progresso}
          >
            <span style={{ width: indeterminado ? undefined : `${progresso}%` }} />
          </div>
        )}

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
        titulo="Canal de atualizações"
        descricao="Vale só para este computador: cada máquina escolhe o seu canal."
        alvo="Canal de atualizações"
      >
        <div className="cfg-canais" role="radiogroup" aria-label="Canal de atualizações">
          {canais.map((c) => {
            const ativo = c.id === canal;
            return (
              <button
                key={c.id}
                type="button"
                role="radio"
                aria-checked={ativo}
                className={`cfg-canal${ativo ? " ativo" : ""}`}
                disabled={instalando || (verificando && !ativo)}
                title={instalando ? "Espere a instalação terminar para trocar o canal." : undefined}
                onClick={() => { if (!ativo) void trocarCanalAtualizacao(c.id); }}
              >
                <span className="cfg-canal-nome">
                  {c.nome}
                  {c.prerelease && <SeloRc />}
                  {c.id === CANAL_PADRAO && <span className="cfg-canal-padrao">padrão</span>}
                </span>
                <span className="cfg-canal-desc">{c.descricao}</span>
              </button>
            );
          })}
        </div>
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
              onClick={atualizarLista}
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
                      {(r.prerelease || ehPrerelease(r.tag_name)) && <SeloRc />}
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
