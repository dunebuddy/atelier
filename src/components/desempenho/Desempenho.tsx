// Tela de Desempenho (#143):
// - Faixa "Agora" (/api/sistema) + resumo objetivo em 1–2 linhas (só anomalias reais)
// - 3 abas limpas [Aplicativo · Agentes · Máquina] preservando estado
// - Investigação de 1ª classe (DetalheEtapa) e Comparador simétrico A × B (Comparador)
// - Polling inteligente (ZERO N+1, 4 s para /api/sistema, 15 s apenas em 1h/Hoje sem inspeção/zoom)

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Bot,
  Copy,
  Cpu,
  Gauge,
  GitCompareArrows,
  LayoutGrid,
  Pause,
  Play,
  Power,
  RefreshCw,
  Settings2,
  X,
} from "lucide-react";
import { api } from "../../api";
import { falhou } from "../../ui";
import { useVisivel } from "../../visivel";
import { Seletor } from "../Seletor";
import { Agora } from "./Agora";
import { Comparador } from "./Comparador";
import { DetalheEtapa } from "./DetalheEtapa";
import { AbaAgentes, AbaAplicativo, LenteRotas } from "./Etapas";
import { QualidadeOrquestrador } from "../conversa/QualidadeOrquestrador";
import { Recursos } from "./Recursos";
import {
  analisarRegressao,
  bytesParaMegas,
  calcularDeriva,
  calcularJanela,
  Caso,
  deltaTempo,
  FiltroConsulta,
  Geral,
  grupoDaEtapa,
  lerEtapa,
  lerGeral,
  lerSistema,
  lerVolta,
  MedidaSistema,
  megas,
  nomeDaEtapa,
  passoRecursos,
  PeriodoPreset,
  PRESETS_PERIODO,
  pressaoAcumuladaMs,
  quandoFoi,
  taxaPorHora,
  tempo,
  textoComparacao,
  vezes,
  Volta,
} from "./dados";
import { copiarTexto, gerarDiagnosticoGeral } from "./diagnostico";
import "./desempenho.css";

type AbaPrincipal = "aplicativo" | "agentes" | "maquina" | "orquestracao";

const POLL_SISTEMA_MS = 4_000;
const POLL_TELEMETRIA_CURTA_MS = 15_000;
/** Pressão acumulada (contagem × mediana) a partir da qual destacamos uma rota no resumo objetivo. */
const PRESSAO_ALERTA_MS = 60_000;

const NOME_ABA: Record<AbaPrincipal, string> = {
  aplicativo: "Aplicativo",
  agentes: "Agentes",
  maquina: "Máquina",
  orquestracao: "Orquestração",
};

interface AlertaResumo {
  id: string;
  nivel: "erro" | "aviso";
  texto: string;
  acao: () => void;
}

export function Desempenho() {
  const [aba, setAba] = useState<AbaPrincipal>("aplicativo");
  const [preset, setPreset] = useState<PeriodoPreset>("7d");
  const [zoom, setZoom] = useState<{ de: number; ate: number } | null>(null);
  const [versao, setVersao] = useState("");
  const [maquina, setMaquina] = useState("");
  const maquinaEscolhidaManual = useRef(false);

  const [aoVivo, setAoVivo] = useState(true);
  const [dados, setDados] = useState<Geral | null>(null);
  const [sistema, setSistema] = useState<MedidaSistema | null>(null);
  const [erro, setErro] = useState<string | null>(null);
  const [carregando, setCarregando] = useState(false);
  const [atualizadoEm, setAtualizadoEm] = useState<number | null>(null);
  const [leitura, setLeitura] = useState(0);
  const [religando, setReligando] = useState(false);
  const [copiando, setCopiando] = useState(false);

  // Navegação secundária (sem perder estado das abas!)
  const [etapaAberta, setEtapaAberta] = useState<string | null>(null);
  const [comparando, setComparando] = useState(false);

  // Estado preservado entre abas
  const [lenteRotas, setLenteRotas] = useState<LenteRotas>("p95");
  const [buscaRota, setBuscaRota] = useState("");
  const [mostrarRotasRapidas, setMostrarRotasRapidas] = useState(false);
  const [rotasAberto, setRotasAberto] = useState(true);
  const [incluirFilhosMem, setIncluirFilhosMem] = useState(false);
  const [mostrarPicos, setMostrarPicos] = useState(true);

  const visivel = useVisivel();
  const reqIdRef = useRef(0);
  const emAndamentoRef = useRef(false);

  const filtroAtual = useCallback((): FiltroConsulta => {
    const janela = zoom ?? calcularJanela(preset);
    return { de: janela.de, ate: janela.ate, versao, maquina };
  }, [preset, zoom, versao, maquina]);

  const lerDados = useCallback(
    (silencioso = false) => {
      if (silencioso && emAndamentoRef.current) return;
      const id = ++reqIdRef.current;
      emAndamentoRef.current = true;
      if (!silencioso) setCarregando(true);
      const f = filtroAtual();

      lerGeral(f)
        .then((d) => {
          if (id !== reqIdRef.current) return;
          // Se houver >1 máquina gravada e o usuário ainda não escolheu manualmente, prioriza esta máquina
          if (
            !maquinaEscolhidaManual.current &&
            !maquina &&
            d.esta_maquina &&
            d.maquinas.length > 1 &&
            d.maquinas.includes(d.esta_maquina)
          ) {
            maquinaEscolhidaManual.current = true;
            setMaquina(d.esta_maquina);
            return;
          }
          setDados(d);
          setErro(null);
          setAtualizadoEm(Date.now());
          setLeitura((n) => n + 1);
        })
        .catch((e: Error) => {
          if (id !== reqIdRef.current) return;
          setErro(e.message);
        })
        .finally(() => {
          if (id === reqIdRef.current) {
            emAndamentoRef.current = false;
            setCarregando(false);
          }
        });
    },
    [filtroAtual, maquina],
  );

  // Leitura inicial e quando filtros/janela mudam
  useEffect(() => {
    if (!visivel) return;
    lerDados(false);
  }, [visivel, lerDados]);

  // Polling de /api/sistema (4 s) enquanto visível e aoVivo
  useEffect(() => {
    if (!visivel) return;
    let vivo = true;
    const puxar = () => {
      lerSistema()
        .then((m) => {
          if (vivo && m) setSistema(m);
        })
        .catch(() => {});
    };
    puxar();
    if (!aoVivo) return () => { vivo = false; };
    const t = window.setInterval(() => {
      if (!document.hidden) puxar();
    }, POLL_SISTEMA_MS);
    return () => {
      vivo = false;
      window.clearInterval(t);
    };
  }, [visivel, aoVivo]);

  // Polling inteligente de /api/telemetria (15 s) APENAS em janelas curtas (1h / Hoje),
  // com aoVivo ligado, coleta ativa e sem estar inspecionando etapa, comparando versões ou em zoom fixo.
  const presetInfo = PRESETS_PERIODO.find((p) => p.id === preset);
  const autoPollTelemetria =
    visivel &&
    aoVivo &&
    !!dados?.ativa &&
    !!presetInfo?.aoVivoAuto &&
    !zoom &&
    !etapaAberta &&
    !comparando;

  useEffect(() => {
    if (!autoPollTelemetria) return;
    const t = window.setInterval(() => {
      if (!document.hidden) lerDados(true);
    }, POLL_TELEMETRIA_CURTA_MS);
    return () => window.clearInterval(t);
  }, [autoPollTelemetria, lerDados]);

  const religarColeta = async () => {
    setReligando(true);
    try {
      const prefs = await api.preferencias();
      await api.mudarPreferencias({ telemetria: { ...prefs.telemetria, ativa: true } });
      lerDados(false);
    } catch (e) {
      falhou(e);
    } finally {
      setReligando(false);
    }
  };

  // Análise de anomalias reais para o resumo objetivo e badges das abas
  const analise = useMemo(() => {
    if (!dados) {
      return {
        alertas: [] as AlertaResumo[],
        comparadas: 0,
        alertasApp: 0,
        alertasAgentes: 0,
        alertasMaquina: 0,
      };
    }

    const alertas: AlertaResumo[] = [];
    let alertasApp = 0;
    let alertasAgentes = 0;
    let alertasMaquina = 0;

    // 1. Regressões reais (n >= 20, >= 20% em mediana ou p95, >= 5 ms)
    const comAnalise = dados.etapas.map((e) => ({ e, a: analisarRegressao(e) }));
    const comparadas = comAnalise.filter((x) => x.a.comparavel).length;
    const regressoesAppNucleo = comAnalise
      .filter((x) => x.a.regressao && grupoDaEtapa(x.e.etapa) !== "agente")
      .sort((a, b) => b.a.impactoMs - a.a.impactoMs);
    const regressoesAgente = comAnalise
      .filter((x) => x.a.regressao && grupoDaEtapa(x.e.etapa) === "agente")
      .sort((a, b) => b.a.impactoMs - a.a.impactoMs);

    alertasApp += regressoesAppNucleo.length;
    alertasAgentes += regressoesAgente.length;

    if (regressoesAppNucleo.length > 0) {
      const top = regressoesAppNucleo[0];
      const peloP95 = top.a.motivo === "p95";
      const dMs = peloP95 ? top.a.deltaP95Ms! : top.a.deltaMedianaMs!;
      const pct = Math.round((peloP95 ? top.a.pctP95! : top.a.pctMediana!) * 100);
      alertas.push({
        id: `reg-${top.e.etapa}`,
        nivel: "erro",
        texto: `${nomeDaEtapa(top.e.etapa)} piorou ${deltaTempo(dMs)} (+${pct}%${peloP95 ? " no p95" : ""})${regressoesAppNucleo.length > 1 ? ` (+${regressoesAppNucleo.length - 1})` : ""}`,
        acao: () => {
          setAba("aplicativo");
          setEtapaAberta(top.e.etapa);
        },
      });
    }

    // 2. SQLite lenta relevante
    const sqlite = dados.etapas.find((e) => e.etapa === "sqlite.lenta");
    if (sqlite && sqlite.contagem > 0) {
      alertasApp += 1;
      alertas.push({
        id: "sqlite-lenta",
        nivel: sqlite.pior >= 500 || sqlite.contagem >= 10 ? "erro" : "aviso",
        texto: `Banco: ${vezes(sqlite.contagem)} ${sqlite.contagem === 1 ? "consulta lenta" : "consultas lentas"} ≥ 50 ms (p95 ${tempo(sqlite.p95)}, pior ${tempo(sqlite.pior)})`,
        acao: () => {
          setAba("aplicativo");
          setEtapaAberta(sqlite.etapa);
        },
      });
    }

    // 3. Pressão acumulada anormal em rota de API
    const topPressao = dados.etapas
      .filter((e) => e.etapa.startsWith("api "))
      .map((e) => ({ e, pressao: pressaoAcumuladaMs(e) }))
      .filter((x) => x.pressao >= PRESSAO_ALERTA_MS)
      .sort((a, b) => b.pressao - a.pressao)[0];

    if (topPressao) {
      alertasApp += 1;
      alertas.push({
        id: `pressao-${topPressao.e.etapa}`,
        nivel: "aviso",
        texto: `Pressão em ${nomeDaEtapa(topPressao.e.etapa)}: ${tempo(topPressao.pressao)} acum. (${vezes(topPressao.e.contagem)}× · ${taxaPorHora(topPressao.e.contagem, dados.de, dados.ate)})`,
        acao: () => {
          setAba("aplicativo");
          setLenteRotas("pressao");
          setRotasAberto(true);
          setEtapaAberta(topPressao.e.etapa);
        },
      });
    }

    // 4. Deriva positiva de RAM do atelier
    const passo = passoRecursos(dados.de, dados.ate);
    const deriva = calcularDeriva(dados.recursos, passo);
    if (deriva.status === "subindo") {
      alertasMaquina += 1;
      alertas.push({
        id: "deriva-ram",
        nivel: "aviso",
        texto: `Memória do atelier subindo (~+${deriva.mbPorHora.toFixed(1)} MB/h em ${deriva.horas.toFixed(1)} h, estimativa)`,
        acao: () => setAba("maquina"),
      });
    }

    return { alertas, comparadas, alertasApp, alertasAgentes, alertasMaquina };
  }, [dados]);

  const copiarDiagnostico = async () => {
    if (!dados || copiando) return;
    setCopiando(true);
    try {
      const f: FiltroConsulta = { de: dados.de, ate: dados.ate, versao, maquina };
      let sqlitePiores: Caso[] | undefined;
      let piorCaso: { caso: Caso; volta: Volta | null } | null = null;

      // Sob demanda (apenas ao clicar em Copiar diagnóstico): enriquece com assinaturas SQL e pior caso + EmVolta
      const sqlEtapa = dados.etapas.find((e) => e.etapa === "sqlite.lenta" && e.contagem > 0);
      const etapaAlvo =
        sqlEtapa?.etapa ??
        [...dados.etapas]
          .filter((e) => grupoDaEtapa(e.etapa) === "app")
          .sort((a, b) => b.p95 - a.p95)[0]?.etapa;

      if (etapaAlvo) {
        const serie = await lerEtapa(f, etapaAlvo, "hora").catch(() => null);
        if (serie?.piores.length) {
          if (etapaAlvo === "sqlite.lenta") sqlitePiores = serie.piores;
          const primeiro = serie.piores[0];
          const volta = await lerVolta(primeiro).catch(() => null);
          piorCaso = { caso: primeiro, volta };
        }
      }

      const md = gerarDiagnosticoGeral({
        dados,
        sistema,
        versaoFiltro: versao,
        maquinaFiltro: maquina,
        sqlitePiores,
        piorCaso,
      });
      await copiarTexto(md, "Diagnóstico copiado para a área de transferência.");
    } finally {
      setCopiando(false);
    }
  };

  const versaoAtual = typeof __VERSAO__ !== "undefined" ? __VERSAO__ : "";
  const estaMaquinaFiltrada = !maquina || !dados?.esta_maquina || maquina === dados.esta_maquina;
  const mostrarSeletorVersao = (dados?.versoes.length ?? 0) > 1;
  const mostrarSeletorMaquina = (dados?.maquinas.length ?? 0) > 1;
  const etapaResumo = useMemo(
    () => (etapaAberta && dados ? dados.etapas.find((e) => e.etapa === etapaAberta) ?? null : null),
    [etapaAberta, dados],
  );

  const selecionarPreset = (p: PeriodoPreset) => {
    setPreset(p);
    setZoom(null);
  };

  const aplicarZoom = (novoDe: number, novoAte: number) => {
    setZoom({ de: novoDe, ate: novoAte });
  };

  // A barra de abas fica acessível mesmo com a leitura de /api/telemetria carregando ou falhando: Orquestração não depende dela
  const barraAbas = (
      <div className="dp-abas-topo">
        <div className="cfg-abas" role="tablist" aria-label="Domínios de desempenho">
          <button
            type="button"
            role="tab"
            aria-selected={aba === "aplicativo"}
            className={`cfg-aba${aba === "aplicativo" ? " ativa" : ""}`}
            onClick={() => setAba("aplicativo")}
          >
            <LayoutGrid size={14} />
            <span>Aplicativo</span>
            {analise.alertasApp > 0 && (
              <span className="cfg-aba-conta dp-aba-alerta">{analise.alertasApp}</span>
            )}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={aba === "agentes"}
            className={`cfg-aba${aba === "agentes" ? " ativa" : ""}`}
            onClick={() => setAba("agentes")}
          >
            <Bot size={14} />
            <span>Agentes</span>
            {analise.alertasAgentes > 0 && (
              <span className="cfg-aba-conta dp-aba-alerta">{analise.alertasAgentes}</span>
            )}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={aba === "maquina"}
            className={`cfg-aba${aba === "maquina" ? " ativa" : ""}`}
            onClick={() => setAba("maquina")}
          >
            <Cpu size={14} />
            <span>Máquina</span>
            {analise.alertasMaquina > 0 && (
              <span className="cfg-aba-conta dp-aba-alerta">{analise.alertasMaquina}</span>
            )}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={aba === "orquestracao"}
            className={`cfg-aba${aba === "orquestracao" ? " ativa" : ""}`}
            onClick={() => setAba("orquestracao")}
          >
            <Gauge size={14} />
            <span>Orquestração</span>
          </button>
        </div>

        {!aoVivo && (
          <button type="button" className="dp-link-sutil" onClick={() => setAoVivo(true)}>
            <Play size={11} /> Retomar ao vivo
          </button>
        )}
      </div>
  );

  const emOrquestracao = aba === "orquestracao";

  return (
    <div className="vista desempenho">
      {/* Cabeçalho principal */}
      <header className="dp-cabeca">
        <div className="dp-cabeca-esq">
          <span className="tipo-chip grande">
            <Activity size={20} />
          </span>
          <div>
            <h1>Desempenho</h1>
            <div className="dp-subtitulo">
              Medições locais do atelier · nada sai deste computador
              {atualizadoEm && (
                <span className="dp-atualizado"> · atualizado às {quandoFoi(atualizadoEm, "hora")}</span>
              )}
            </div>
          </div>
        </div>

        <div className="dp-cabeca-acoes">
          <button
            type="button"
            className={`dp-pilula-vivo${aoVivo ? " ligado" : ""}`}
            aria-pressed={aoVivo}
            onClick={() => setAoVivo((v) => !v)}
            title={
              aoVivo
                ? autoPollTelemetria
                  ? "Ao vivo: máquina a cada 4 s e medições a cada 15 s. Clique para pausar durante inspeção."
                  : "Ao vivo na faixa Agora (4 s); janelas longas são atualizadas manualmente. Clique para pausar."
                : "Pausado para inspeção. Clique para retomar."
            }
          >
            {aoVivo ? <span className="dp-ponto-vivo" /> : <Pause size={11} />}
            <span>{aoVivo ? "Ao vivo" : "Pausado"}</span>
          </button>

          <button
            type="button"
            className="btn"
            disabled={carregando}
            onClick={() => lerDados(false)}
            title="Atualizar medições agora"
          >
            <RefreshCw size={13} className={carregando ? "girando" : ""} /> Atualizar
          </button>

          <button
            type="button"
            className={`btn${comparando ? " primario" : ""}`}
            onClick={() => {
              setEtapaAberta(null);
              setComparando((v) => !v);
            }}
            disabled={!dados}
            title="Comparar duas versões lado a lado de forma simétrica"
          >
            <GitCompareArrows size={13} /> Comparar versões
          </button>

          <button
            type="button"
            className="btn"
            disabled={!dados || copiando}
            onClick={copiarDiagnostico}
            title="Copiar resumo Markdown sanitizado para colar num agente ou issue"
          >
            <Copy size={13} /> {copiando ? "Copiando…" : "Copiar diagnóstico"}
          </button>

          <button
            type="button"
            className="btn"
            onClick={() => window.dispatchEvent(new CustomEvent("atelier:config", { detail: "desempenho" }))}
            title="Configurar coleta, retenção e limite de espaço"
          >
            <Settings2 size={13} /> Coleta
          </button>
        </div>
      </header>

      {/* Faixa compacta "Agora" (sempre disponível via /api/sistema, mesmo com coleta desligada) */}
      <Agora medida={sistema} />

      {/* Comparador simétrico A × B */}
      {comparando && dados ? (
        <Comparador
          versoes={dados.versoes}
          maquinas={dados.maquinas}
          estaMaquina={dados.esta_maquina}
          maquinaInicial={maquina}
          voltar={() => setComparando(false)}
        />
      ) : (
        <>
          {/* Barra de recortes (período, versão e computador valem só para a telemetria de desempenho) */}
          {!emOrquestracao && <div className="dp-barra-recortes">
            <div className="dp-segmento" role="group" aria-label="Período">
              {PRESETS_PERIODO.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  className={!zoom && preset === p.id ? "ligado" : ""}
                  aria-pressed={!zoom && preset === p.id}
                  onClick={() => selecionarPreset(p.id)}
                >
                  {p.rotulo}
                </button>
              ))}
            </div>

            {zoom && (
              <span className="dp-zoom-badge">
                Zoom: {quandoFoi(zoom.de, "diaHora")} – {quandoFoi(zoom.ate, "diaHora")}
                <button type="button" onClick={() => setZoom(null)} title="Voltar ao período">
                  <X size={12} /> Voltar ao período
                </button>
              </span>
            )}

            <span className="dp-vao" />

            <div className="dp-filtros-dir">
              {mostrarSeletorVersao ? (
                <label className="dp-filtro">
                  Versão
                  <Seletor className="campo" value={versao} aoMudar={setVersao} aria-label="Filtrar por versão">
                    <option value="">todas</option>
                    {dados?.versoes.map((v) => (
                      <option key={v} value={v}>
                        {v === versaoAtual ? `${v} (atual)` : v}
                      </option>
                    ))}
                  </Seletor>
                </label>
              ) : (
                dados &&
                dados.versoes.length === 1 && (
                  <span className="dp-filtro-fixo">
                    v{dados.versoes[0]}
                    {dados.versoes[0] === versaoAtual ? " (atual)" : ""}
                  </span>
                )
              )}

              {mostrarSeletorMaquina ? (
                <label className="dp-filtro">
                  Computador
                  <Seletor
                    className="campo"
                    value={maquina}
                    aoMudar={(v) => {
                      maquinaEscolhidaManual.current = true;
                      setMaquina(v);
                    }}
                    aria-label="Filtrar por computador"
                  >
                    <option value="">todos</option>
                    {dados?.maquinas.map((m) => (
                      <option key={m} value={m}>
                        {m === dados.esta_maquina ? `${m} (este computador)` : m}
                      </option>
                    ))}
                  </Seletor>
                </label>
              ) : (
                dados &&
                dados.maquinas.length === 1 && (
                  <span className="dp-filtro-fixo">
                    {dados.maquinas[0]}
                    {dados.maquinas[0] === dados.esta_maquina ? " (este computador)" : ""}
                  </span>
                )
              )}
            </div>
          </div>}

          {!emOrquestracao && dados && (
            <div className="dp-comparacao-linha">
              <span>{textoComparacao(dados, versao)}</span>
              {!presetInfo?.aoVivoAuto && !zoom && (
                <span className="dp-fraco"> · janela longa (atualização manual)</span>
              )}
            </div>
          )}

          {!emOrquestracao && erro && <div className="dp-aviso erro">Não consegui ler as medições: {erro}</div>}

          {/* Aviso de coleta desligada com ação inline para religar */}
          {!emOrquestracao && dados && !dados.ativa && (
            <div className="dp-aviso">
              <AlertTriangle size={14} />
              <span>A coleta em disco está desligada: exibindo o histórico já guardado.</span>
              <span className="dp-vao" />
              <button type="button" className="btn" disabled={religando} onClick={religarColeta}>
                <Power size={13} /> {religando ? "Ligando…" : "Religar coleta"}
              </button>
            </div>
          )}

          {/* Aviso discreto de eventos perdidos */}
          {!emOrquestracao && dados && dados.perdidos > 0 && (
            <div className="dp-aviso sutil">
              <AlertTriangle size={13} />
              <span>
                Desde que o app abriu, {vezes(dados.perdidos)} medições foram descartadas por excesso no buffer.
              </span>
            </div>
          )}

          {emOrquestracao ? (
            <>
              {barraAbas}
              <QualidadeOrquestrador />
            </>
          ) : !dados ? (
            <>
              {barraAbas}
              {!erro && <div className="vazio-grande">Lendo as medições…</div>}
            </>
          ) : etapaAberta ? (
            <DetalheEtapa
              etapa={etapaAberta}
              resumo={etapaResumo}
              filtroBase={filtroAtual()}
              de={dados.de}
              ate={dados.ate}
              abaOrigem={NOME_ABA[aba]}
              versaoDaLeitura={leitura}
              voltar={() => setEtapaAberta(null)}
            />
          ) : (
            <>
              {/* Resumo objetivo em 1–2 linhas (só anomalias reais; nunca "Tudo perfeito" falso) */}
              <div className={`dp-resumo-objetivo${analise.alertas.length > 0 ? " tem-alertas" : ""}`}>
                {analise.alertas.length > 0 ? (
                  <div className="dp-resumo-lista">
                    {analise.alertas.slice(0, 3).map((al) => (
                      <button
                        key={al.id}
                        type="button"
                        className={`dp-alerta-chip ${al.nivel}`}
                        onClick={al.acao}
                      >
                        <AlertTriangle size={12} />
                        <span>{al.texto}</span>
                      </button>
                    ))}
                  </div>
                ) : (
                  <span className="dp-resumo-discreto">
                    {analise.comparadas > 0
                      ? `Nenhuma regressão relevante detectada nas ${analise.comparadas} ${analise.comparadas === 1 ? "ação comparada" : "ações comparadas"} (n ≥ 20).`
                      : dados.etapas.length > 0
                        ? "Sem anomalias imediatas — ainda faltam amostras (n ≥ 20 dos dois lados) para detectar regressões."
                        : "Nenhuma medição gravada nesta janela."}
                  </span>
                )}
              </div>

              {barraAbas}

              {/* Conteúdo da aba ativa */}
              {aba === "aplicativo" && (
                <AbaAplicativo
                  dados={dados}
                  abrir={setEtapaAberta}
                  lenteRotas={lenteRotas}
                  setLenteRotas={setLenteRotas}
                  buscaRota={buscaRota}
                  setBuscaRota={setBuscaRota}
                  mostrarRotasRapidas={mostrarRotasRapidas}
                  setMostrarRotasRapidas={setMostrarRotasRapidas}
                  rotasAberto={rotasAberto}
                  setRotasAberto={setRotasAberto}
                />
              )}

              {aba === "agentes" && <AbaAgentes dados={dados} abrir={setEtapaAberta} />}

              {aba === "maquina" && (
                <Recursos
                  dados={dados}
                  sistema={sistema}
                  estaMaquinaFiltrada={estaMaquinaFiltrada}
                  incluirFilhos={incluirFilhosMem}
                  setIncluirFilhos={setIncluirFilhosMem}
                  mostrarPicos={mostrarPicos}
                  setMostrarPicos={setMostrarPicos}
                  aoDarZoom={aplicarZoom}
                />
              )}

              <p className="dica dp-rodape">
                {dados.dias_gravados} {dados.dias_gravados === 1 ? "dia guardado" : "dias guardados"} (
                {bytesParaMegas(dados.bytes)} de {megas(dados.max_mb)}), retenção de {dados.retencao_dias} dias, em{" "}
                <code>{dados.pasta}</code>.
              </p>
            </>
          )}
        </>
      )}
    </div>
  );
}
