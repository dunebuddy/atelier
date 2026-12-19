// Abas Aplicativo (Interface & Ditado, Banco SQLite, Rotas da API) e Agentes (escala própria em s/min).

import { useMemo } from "react";
import { ChevronDown, ChevronRight, Database, Flame, Gauge, Search, TrendingDown, TrendingUp, X } from "lucide-react";
import {
  analisarRegressao,
  classificarPercepcao,
  deltaTempo,
  DESCRICOES_AGENTE,
  Etapa,
  Geral,
  grupoDaEtapa,
  limiaresPercepcao,
  MIN_AMOSTRAS_REGRESSAO,
  nomeDaEtapa,
  partesRota,
  posNaRegua,
  pressaoAcumuladaMs,
  ROTULO_FAIXA,
  taxaPorHora,
  tempo,
  vezes,
} from "./dados";

export type LenteRotas = "p95" | "pressao";

/** Limiares de ruído para ocultar rotas rápidas e estáveis quando não há busca. */
const ROTA_RAPIDA_P95_MS = 15;
const ROTA_RAPIDA_PRESSAO_MS = 5000;

const INTERACOES_UI = new Set(["abrir.documento", "abrir.visao", "abrir.conversa", "abrir.tela"]);
const ORDEM_AGENTE = ["agente.abrir", "agente.primeira_resposta", "agente.turno"];

/** Cápsula visual `mediana ●── p95 ┄ pior` sobre a régua discreta de percepção humana (exclusiva para Interface). */
function ReguaPerceptual({ e }: { e: Etapa }) {
  const lim = limiaresPercepcao(e.etapa);
  const pMed = posNaRegua(e.mediana, lim.tetoEscala);
  const p95 = Math.max(pMed, posNaRegua(e.p95, lim.tetoEscala));
  const pPior = Math.max(p95, posNaRegua(e.pior, lim.tetoEscala));

  const zInst = posNaRegua(lim.instantaneo, lim.tetoEscala);
  const zFluido = posNaRegua(lim.fluido, lim.tetoEscala);
  const zPerc = posNaRegua(lim.perceptivel, lim.tetoEscala);

  const faixaMed = classificarPercepcao(e.etapa, e.mediana);
  const faixaP95 = classificarPercepcao(e.etapa, e.p95);

  const dica =
    `Mediana ${tempo(e.mediana)} (${ROTULO_FAIXA[faixaMed].toLowerCase()}) · ` +
    `p95 ${tempo(e.p95)} (${ROTULO_FAIXA[faixaP95].toLowerCase()}) · ` +
    `pior ${tempo(e.pior)}\n` +
    `Régua: <${tempo(lim.instantaneo)} instantâneo · <${tempo(lim.fluido)} fluido · <${tempo(lim.perceptivel)} perceptível · >${tempo(lim.perceptivel)} lento`;

  return (
    <div className="dp-regua-wrap" title={dica} aria-label={dica}>
      <div className="dp-regua-trilho">
        <span className="dp-zona inst" style={{ left: "0%", width: `${zInst}%` }} />
        <span className="dp-zona fluido" style={{ left: `${zInst}%`, width: `${zFluido - zInst}%` }} />
        <span className="dp-zona perc" style={{ left: `${zFluido}%`, width: `${zPerc - zFluido}%` }} />
        <span className="dp-zona lento" style={{ left: `${zPerc}%`, width: `${100 - zPerc}%` }} />

        {/* Cauda pontilhada p95 ┄ pior */}
        {pPior > p95 + 0.5 && (
          <span
            className="dp-capsula-cauda"
            style={{ left: `${p95}%`, width: `${Math.max(1, pPior - p95)}%` }}
          />
        )}
        {/* Barra sólida mediana ── p95 */}
        <span
          className={`dp-capsula-barra ${faixaP95}`}
          style={{ left: `${pMed}%`, width: `${Math.max(1.5, p95 - pMed)}%` }}
        />
        {/* Marcador da mediana */}
        <span className={`dp-capsula-med ${faixaMed}`} style={{ left: `${pMed}%` }} />
        {/* Marcador discreto do pior */}
        {pPior > p95 + 1 && <span className="dp-capsula-pior" style={{ left: `${pPior}%` }} />}
      </div>
    </div>
  );
}

/** Exibição honesta da mudança: delta em ms + % secundário, esmaecendo quando n < 20. */
function CelulaMudanca({ e, permitirAlarme = true }: { e: Etapa; permitirAlarme?: boolean }) {
  const a = analisarRegressao(e);
  if (!e.antes) return <span className="dp-fraco">—</span>;

  if (a.amostraPequena) {
    const dica = `Amostra pequena para comparar com segurança: ${vezes(e.antes.contagem)} antes → ${vezes(e.contagem)} agora (mínimo ${MIN_AMOSTRAS_REGRESSAO} de cada lado)`;
    return (
      <span className="dp-amostra-pequena" title={dica}>
        {a.deltaMedianaMs != null ? deltaTempo(a.deltaMedianaMs) : "—"}
        <small>n pequeno</small>
      </span>
    );
  }

  if (a.deltaMedianaMs == null || a.pctMediana == null) return <span className="dp-fraco">—</span>;
  const pct = Math.round(a.pctMediana * 100);
  const pctTexto = pct !== 0 ? `${pct > 0 ? "+" : ""}${pct}%` : "0%";

  if (!permitirAlarme || e.etapa === "agente.turno") {
    return (
      <span
        className="dp-fraco"
        title={`Mediana: ${tempo(e.antes.mediana)} → ${tempo(e.mediana)} (informativo; depende do modelo e da tarefa)`}
      >
        {deltaTempo(a.deltaMedianaMs)} <small>({pctTexto})</small>
      </span>
    );
  }

  if (a.regressao) {
    const peloP95 = a.motivo === "p95";
    const deltaExib = peloP95 ? a.deltaP95Ms! : a.deltaMedianaMs;
    const pctExib = Math.round((peloP95 ? a.pctP95! : a.pctMediana) * 100);
    return (
      <span
        className="dp-pior"
        title={`Mediana ${tempo(e.antes.mediana)} → ${tempo(e.mediana)} · p95 ${tempo(e.antes.p95)} → ${tempo(e.p95)} · n=${vezes(e.antes.contagem)}→${vezes(e.contagem)}`}
      >
        <TrendingUp size={13} />
        <span>{deltaTempo(deltaExib)}</span>
        <small>({pctExib > 0 ? "+" : ""}{pctExib}%{peloP95 ? " p95" : ""})</small>
      </span>
    );
  }

  if (a.melhora) {
    const peloP95 = a.pctMediana > -0.2 && (a.pctP95 ?? 0) <= -0.2;
    const deltaExib = peloP95 ? a.deltaP95Ms! : a.deltaMedianaMs;
    const pctExib = Math.round((peloP95 ? a.pctP95! : a.pctMediana) * 100);
    return (
      <span
        className="dp-melhor"
        title={`Mediana ${tempo(e.antes.mediana)} → ${tempo(e.mediana)} · p95 ${tempo(e.antes.p95)} → ${tempo(e.p95)}`}
      >
        <TrendingDown size={13} />
        <span>{deltaTempo(deltaExib)}</span>
        <small>({pctExib}%)</small>
      </span>
    );
  }

  return (
    <span
      className="dp-fraco"
      title={`Mediana ${tempo(e.antes.mediana)} → ${tempo(e.mediana)} · p95 ${tempo(e.antes.p95)} → ${tempo(e.p95)}`}
    >
      estável{pct !== 0 ? ` (${pctTexto})` : ""}
    </span>
  );
}

function TabelaInterface({
  titulo,
  etapas,
  abrir,
}: {
  titulo: string;
  etapas: Etapa[];
  abrir: (etapa: string) => void;
}) {
  if (!etapas.length) return null;
  return (
    <div className="dp-subbloco">
      <div className="dp-subbloco-titulo">{titulo}</div>
      <div className="dp-rolagem">
        <table className="dp-tabela dp-tabela-ui">
          <thead>
            <tr>
              <th>Ação</th>
              <th className="dp-col-regua" title="Mediana ●── p95 ┄ pior contra a régua de percepção humana">
                Sensação (mediana · p95 · pior)
              </th>
              <th className="num" title="Metade das vezes foi mais rápida que isto">Mediana</th>
              <th className="num" title="95 em cada 100 vezes foi mais rápida que isto">p95</th>
              <th>Mudança</th>
              <th className="num">Vezes</th>
            </tr>
          </thead>
          <tbody>
            {etapas.map((e) => (
              <tr key={e.etapa} onClick={() => abrir(e.etapa)}>
                <td>
                  <button type="button" className="dp-nome" title={e.etapa}>
                    {nomeDaEtapa(e.etapa)}
                  </button>
                </td>
                <td className="dp-col-regua">
                  <ReguaPerceptual e={e} />
                </td>
                <td className="num">{tempo(e.mediana)}</td>
                <td className="num forte">{tempo(e.p95)}</td>
                <td>
                  <CelulaMudanca e={e} />
                </td>
                <td className="num dp-fraco">{vezes(e.contagem)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

export function AbaAplicativo({
  dados,
  abrir,
  lenteRotas,
  setLenteRotas,
  buscaRota,
  setBuscaRota,
  mostrarRotasRapidas,
  setMostrarRotasRapidas,
  rotasAberto,
  setRotasAberto,
}: {
  dados: Geral;
  abrir: (etapa: string) => void;
  lenteRotas: LenteRotas;
  setLenteRotas: (l: LenteRotas) => void;
  buscaRota: string;
  setBuscaRota: (s: string) => void;
  mostrarRotasRapidas: boolean;
  setMostrarRotasRapidas: (v: boolean) => void;
  rotasAberto: boolean;
  setRotasAberto: (v: boolean) => void;
}) {
  const { interacoes, inicializacao, sqlite, rotas } = useMemo(() => {
    const uiTodas = dados.etapas.filter((e) => grupoDaEtapa(e.etapa) === "app");
    const interacoes = uiTodas
      .filter((e) => INTERACOES_UI.has(e.etapa))
      .sort((a, b) => b.p95 - a.p95);
    const inicializacao = uiTodas
      .filter((e) => !INTERACOES_UI.has(e.etapa))
      .sort((a, b) => b.p95 - a.p95);
    const sqlite = dados.etapas.find((e) => e.etapa === "sqlite.lenta") ?? null;
    const rotas = dados.etapas.filter((e) => e.etapa.startsWith("api "));
    return { interacoes, inicializacao, sqlite, rotas };
  }, [dados.etapas]);

  const { rotasVisiveis, qtdOcultas, maxPressao } = useMemo(() => {
    const q = buscaRota.trim().toLowerCase();
    const filtradas = q
      ? rotas.filter((e) => e.etapa.toLowerCase().includes(q) || nomeDaEtapa(e.etapa).toLowerCase().includes(q))
      : rotas;

    const ehRapidaEEstavel = (e: Etapa) =>
      e.p95 < ROTA_RAPIDA_P95_MS &&
      pressaoAcumuladaMs(e) < ROTA_RAPIDA_PRESSAO_MS &&
      !analisarRegressao(e).regressao;

    const relevantes = filtradas.filter((e) => !ehRapidaEEstavel(e));
    const rapidas = filtradas.filter(ehRapidaEEstavel);

    const lista = q || mostrarRotasRapidas || relevantes.length === 0 ? filtradas : relevantes;
    const ordenadas = [...lista].sort((a, b) =>
      lenteRotas === "pressao"
        ? pressaoAcumuladaMs(b) - pressaoAcumuladaMs(a) || b.contagem - a.contagem
        : b.p95 - a.p95 || pressaoAcumuladaMs(b) - pressaoAcumuladaMs(a),
    );
    const maxPressao = Math.max(1, ...rotas.map(pressaoAcumuladaMs));
    return {
      rotasVisiveis: ordenadas,
      qtdOcultas: !q && !mostrarRotasRapidas && relevantes.length > 0 ? rapidas.length : 0,
      maxPressao,
    };
  }, [rotas, buscaRota, mostrarRotasRapidas, lenteRotas]);

  const temUi = interacoes.length > 0 || inicializacao.length > 0;

  return (
    <div className="dp-aba-corpo">
      {/* 1. Interface & Ditado */}
      <section className="dp-cartao">
        <div className="dp-cartao-topo">
          <div className="dp-cartao-titulo-bloco">
            <h3>Interface &amp; Ditado</h3>
            <span className="dp-resumo">O que você sente na mão ao clicar, abrir e ditar</span>
          </div>
          <div className="dp-legenda-regua" aria-hidden>
            <span><i className="dp-regua-amostra inst" /> &lt;100 ms</span>
            <span><i className="dp-regua-amostra fluido" /> 100–300 ms</span>
            <span><i className="dp-regua-amostra perc" /> 300 ms–1 s</span>
            <span><i className="dp-regua-amostra lento" /> &gt;1 s</span>
          </div>
        </div>
        {!temUi ? (
          <div className="dp-vazio-inline">Nenhuma interação de interface medida neste período.</div>
        ) : (
          <>
            <TabelaInterface titulo="Interações" etapas={interacoes} abrir={abrir} />
            <TabelaInterface titulo="Inicialização e ditado" etapas={inicializacao} abrir={abrir} />
          </>
        )}
      </section>

      {/* 2. Banco de dados (sqlite.lenta) */}
      {sqlite && sqlite.contagem > 0 ? (
        <section className="dp-cartao dp-cartao-sql">
          <div className="dp-sql-linha">
            <div className="dp-sql-info">
              <div className="dp-sql-titulo">
                <Database size={15} />
                <h3>Banco de dados · Consultas lentas</h3>
                <span className="dp-selo-neutro">≥ 50 ms</span>
              </div>
              <p className="dp-sql-desc">
                Registra apenas consultas SQLite que levaram 50 ms ou mais.{" "}
                <strong>{vezes(sqlite.contagem)}</strong> {sqlite.contagem === 1 ? "ocorrência" : "ocorrências"} (
                {taxaPorHora(sqlite.contagem, dados.de, dados.ate)}) · mediana <strong>{tempo(sqlite.mediana)}</strong>{" "}
                · p95 <strong>{tempo(sqlite.p95)}</strong> · pior <strong>{tempo(sqlite.pior)}</strong>.
              </p>
            </div>
            <div className="dp-sql-acoes">
              <CelulaMudanca e={sqlite} />
              <button type="button" className="btn" onClick={() => abrir(sqlite.etapa)}>
                Inspecionar consultas
              </button>
            </div>
          </div>
        </section>
      ) : (
        <div className="dp-sql-ok">
          <Database size={13} />
          <span>Banco de dados: nenhuma consulta SQLite acima de 50 ms neste período.</span>
        </div>
      )}

      {/* 3. Núcleo · Rotas da API */}
      <section className="dp-cartao">
        <div className="dp-cartao-topo">
          <button
            type="button"
            className="dp-recolher-cabeca"
            aria-expanded={rotasAberto}
            onClick={() => setRotasAberto(!rotasAberto)}
          >
            {rotasAberto ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
            <h3>Núcleo · Rotas da API</h3>
            <span className="dp-resumo">{rotas.length} {rotas.length === 1 ? "rota" : "rotas"}</span>
          </button>

          {rotasAberto && (
            <div className="dp-controles-cartao">
              <div className="dp-segmento compacto" role="group" aria-label="Lente das rotas">
                <button
                  type="button"
                  className={lenteRotas === "p95" ? "ligado" : ""}
                  aria-pressed={lenteRotas === "p95"}
                  onClick={() => setLenteRotas("p95")}
                  title="Ordena por quem travou mais quando rodou (p95)"
                >
                  <Gauge size={12} /> Engasgos (p95)
                </button>
                <button
                  type="button"
                  className={lenteRotas === "pressao" ? "ligado" : ""}
                  aria-pressed={lenteRotas === "pressao"}
                  onClick={() => setLenteRotas("pressao")}
                  title="Ordena pelo tempo acumulado estimado (vezes × mediana)"
                >
                  <Flame size={12} /> Pressão acumulada
                </button>
              </div>
              <div className="dp-busca-inline">
                <Search size={12} aria-hidden />
                <input
                  type="text"
                  value={buscaRota}
                  onChange={(e) => setBuscaRota(e.target.value)}
                  placeholder="Filtrar rota…"
                  aria-label="Filtrar rotas da API"
                />
                {buscaRota && (
                  <button
                    type="button"
                    className="dp-busca-limpar"
                    onClick={() => setBuscaRota("")}
                    aria-label="Limpar busca de rotas"
                  >
                    <X size={12} />
                  </button>
                )}
              </div>
            </div>
          )}
        </div>

        {rotasAberto && (
          <>
            {!rotasVisiveis.length ? (
              <div className="dp-vazio-inline">
                {buscaRota.trim() ? `Nenhuma rota encontrada para “${buscaRota.trim()}”.` : "Nenhuma rota medida neste período."}
              </div>
            ) : (
              <div className="dp-rolagem">
                <table className="dp-tabela dp-tabela-rotas">
                  <thead>
                    <tr>
                      <th>Rota</th>
                      {lenteRotas === "pressao" && (
                        <th className="dp-col-pressao" title="Tempo acumulado estimado: vezes × mediana">
                          Pressão acumulada
                        </th>
                      )}
                      <th className="num">Vezes</th>
                      <th className="num">Taxa</th>
                      <th className="num">Mediana</th>
                      <th className="num">p95</th>
                      <th>Mudança</th>
                    </tr>
                  </thead>
                  <tbody>
                    {rotasVisiveis.map((e) => {
                      const pr = partesRota(e.etapa);
                      const pressao = pressaoAcumuladaMs(e);
                      const pctPressao = Math.max(2, Math.min(100, (pressao / maxPressao) * 100));
                      return (
                        <tr key={e.etapa} onClick={() => abrir(e.etapa)}>
                          <td>
                            <button type="button" className="dp-nome dp-rota-nome" title={e.etapa}>
                              {pr ? (
                                <>
                                  <span className="dp-metodo">{pr.metodo}</span>
                                  <code className="dp-caminho">{pr.caminho}</code>
                                </>
                              ) : (
                                nomeDaEtapa(e.etapa)
                              )}
                            </button>
                          </td>
                          {lenteRotas === "pressao" && (
                            <td className="dp-col-pressao">
                              <div className="dp-pressao-cel">
                                <span className="dp-pressao-barra">
                                  <i style={{ width: `${pctPressao}%` }} />
                                </span>
                                <span className="dp-pressao-val">{tempo(pressao)}</span>
                              </div>
                            </td>
                          )}
                          <td className="num">{vezes(e.contagem)}</td>
                          <td className="num dp-fraco">{taxaPorHora(e.contagem, dados.de, dados.ate)}</td>
                          <td className="num">{tempo(e.mediana)}</td>
                          <td className="num forte">{tempo(e.p95)}</td>
                          <td>
                            <CelulaMudanca e={e} />
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}

            {qtdOcultas > 0 && (
              <div className="dp-rotas-rodape">
                <button
                  type="button"
                  className="dp-link-sutil"
                  onClick={() => setMostrarRotasRapidas(true)}
                >
                  Mostrar {qtdOcultas} {qtdOcultas === 1 ? "rota rápida e estável" : "rotas rápidas e estáveis"} (p95 &lt; 15 ms, pressão &lt; 5 s)
                </button>
              </div>
            )}
            {mostrarRotasRapidas && !buscaRota.trim() && (
              <div className="dp-rotas-rodape">
                <button
                  type="button"
                  className="dp-link-sutil"
                  onClick={() => setMostrarRotasRapidas(false)}
                >
                  Recolher rotas rápidas e estáveis
                </button>
              </div>
            )}
          </>
        )}
      </section>
    </div>
  );
}

export function AbaAgentes({ dados, abrir }: { dados: Geral; abrir: (etapa: string) => void }) {
  const etapas = useMemo(() => {
    const lista = dados.etapas.filter((e) => grupoDaEtapa(e.etapa) === "agente");
    return lista.sort((a, b) => {
      const ia = ORDEM_AGENTE.indexOf(a.etapa);
      const ib = ORDEM_AGENTE.indexOf(b.etapa);
      return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib);
    });
  }, [dados.etapas]);

  if (!etapas.length) {
    return (
      <div className="vazio-grande">
        Nenhuma atividade de agentes medida neste período.
      </div>
    );
  }

  return (
    <div className="dp-aba-corpo">
      <div className="dp-nota-escala">
        Tempos de agentes rodam em escala própria (segundos e minutos) e dependem do provedor, modelo e tamanho do pedido.
        As três fases são medidas de forma independente — não devem ser somadas nem subtraídas entre si.
      </div>

      <div className="dp-agentes-grade">
        {etapas.map((e) => {
          const ehTurno = e.etapa === "agente.turno";
          return (
            <button
              type="button"
              key={e.etapa}
              className="dp-cartao dp-agente-cartao"
              onClick={() => abrir(e.etapa)}
            >
              <div className="dp-agente-cabeca">
                <div>
                  <h3>{nomeDaEtapa(e.etapa)}</h3>
                  <p className="dp-agente-desc">
                    {DESCRICOES_AGENTE[e.etapa] ?? e.etapa}
                  </p>
                </div>
                <span className="dp-agente-vezes">{vezes(e.contagem)}×</span>
              </div>

              <div className="dp-agente-numeros">
                <div>
                  <span className="dp-rotulo-peq">Mediana</span>
                  <strong className="dp-val-grande">{tempo(e.mediana)}</strong>
                </div>
                <div>
                  <span className="dp-rotulo-peq">p95</span>
                  <strong className="dp-val-grande">{tempo(e.p95)}</strong>
                </div>
                <div>
                  <span className="dp-rotulo-peq">Pior</span>
                  <strong className="dp-val-med">{tempo(e.pior)}</strong>
                </div>
                <div className="dp-agente-mudanca">
                  <span className="dp-rotulo-peq">{ehTurno ? "Referência" : "Comparação"}</span>
                  <CelulaMudanca e={e} permitirAlarme={!ehTurno} />
                </div>
              </div>

              <div className="dp-agente-rodape">
                <code>{e.etapa}</code>
                <span>Clique para ver piores casos por agente e partida →</span>
              </div>
            </button>
          );
        })}
      </div>
    </div>
  );
}
