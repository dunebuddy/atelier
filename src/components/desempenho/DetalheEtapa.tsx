// Investigação de 1ª classe de uma etapa: evolução temporal (mediana + p95 + contagem),
// agrupamento automático de assinaturas dos piores casos, lista + contexto lado a lado (split 38/62)
// com navegação por teclado (↑/↓) e mini-cronologia horizontal (Gantt) do EmVolta.

import { useEffect, useMemo, useState } from "react";
import { ArrowLeft, Copy, X } from "lucide-react";
import { falhou } from "../../ui";
import { Grafico } from "./Grafico";
import {
  agruparAssinaturas,
  Caso,
  chaveCaso,
  Etapa,
  FiltroConsulta,
  formatarDetalhe,
  Grao,
  lerEtapa,
  lerVolta,
  megas,
  nomeDaEtapa,
  porcento,
  quandoFoi,
  Serie,
  tempo,
  vezes,
  Volta,
} from "./dados";
import { copiarTexto, gerarDiagnosticoCaso, gerarDiagnosticoEtapa } from "./diagnostico";

const PASSOS: Record<Grao, number> = {
  hora: 3_600_000,
  dia: 86_400_000,
  semana: 7 * 86_400_000,
};

function graosDisponiveis(duracaoMs: number): { id: Grao; rotulo: string }[] {
  const HORA = 3_600_000;
  const DIA = 86_400_000;
  if (duracaoMs <= 3 * HORA) return [{ id: "hora", rotulo: "Por hora" }];
  if (duracaoMs <= 36 * HORA) {
    return [
      { id: "hora", rotulo: "Por hora" },
      { id: "dia", rotulo: "Por dia" },
    ];
  }
  if (duracaoMs <= 9 * DIA) {
    return [
      { id: "hora", rotulo: "Por hora" },
      { id: "dia", rotulo: "Por dia" },
    ];
  }
  return [
    { id: "hora", rotulo: "Por hora" },
    { id: "dia", rotulo: "Por dia" },
    { id: "semana", rotulo: "Por semana" },
  ];
}

function PainelCaso({ caso, ehSql }: { caso: Caso; ehSql: boolean }) {
  const [volta, setVolta] = useState<Volta | null>(null);
  const [carregando, setCarregando] = useState(true);
  const chave = chaveCaso(caso);

  useEffect(() => {
    let vivo = true;
    setCarregando(true);
    setVolta(null);
    lerVolta(caso)
      .then((v) => {
        if (vivo) {
          setVolta(v);
          setCarregando(false);
        }
      })
      .catch((e) => {
        if (vivo) setCarregando(false);
        falhou(e);
      });
    return () => {
      vivo = false;
    };
  }, [chave]); // eslint-disable-line react-hooks/exhaustive-deps

  const { mesmaMaquina, outraMaquina } = useMemo(() => {
    if (!volta) return { mesmaMaquina: [] as Caso[], outraMaquina: [] as Caso[] };
    const eu = volta.junto.findIndex(
      (j) => j.quando === caso.quando && j.etapa === caso.etapa && j.duracao_ms === caso.duracao_ms,
    );
    const resto = volta.junto.filter((_, i) => i !== eu);
    const mesma = resto
      .filter((j) => j.maquina === caso.maquina)
      .sort((a, b) => a.quando - b.quando || b.duracao_ms - a.duracao_ms);
    const outra = resto.filter((j) => j.maquina !== caso.maquina);
    return { mesmaMaquina: mesma, outraMaquina: outra };
  }, [volta, caso]);

  // Janela da mini-cronologia: [caso.quando - 1000, caso.quando + caso.duracao_ms + 1000]
  const winDe = caso.quando - 1000;
  const winAte = caso.quando + Math.max(10, caso.duracao_ms) + 1000;
  const winSpan = Math.max(1, winAte - winDe);

  const posGantt = (inicio: number, durMs: number) => {
    const fim = inicio + Math.max(1, durMs);
    const cortouEsq = inicio < winDe;
    const cortouDir = fim > winAte;
    const clampedIni = Math.max(winDe, Math.min(winAte, inicio));
    const clampedFim = Math.max(clampedIni, Math.min(winAte, fim));
    const esq = ((clampedIni - winDe) / winSpan) * 100;
    const larg = Math.max(1.2, ((clampedFim - clampedIni) / winSpan) * 100);
    return { esq, larg, cortouEsq, cortouDir };
  };

  const barraPrincipal = posGantt(caso.quando, caso.duracao_ms);
  const r = volta?.recursos;

  return (
    <div className="dp-caso-painel">
      <div className="dp-caso-cabeca">
        <div>
          <div className="dp-caso-duracao">{tempo(caso.duracao_ms)}</div>
          <div className="dp-caso-meta">
            <span>{quandoFoi(caso.quando)}</span>
            <span>·</span>
            <span>v{caso.versao}</span>
            <span>·</span>
            <span>{caso.maquina}</span>
          </div>
        </div>
        <button
          type="button"
          className="btn"
          onClick={() => copiarTexto(gerarDiagnosticoCaso(caso, volta), "Caso copiado para a área de transferência.")}
        >
          <Copy size={13} /> Copiar este caso
        </button>
      </div>

      {caso.detalhe && (
        <div className="dp-caso-detalhe-box">
          <div className="dp-rotulo-peq">{ehSql ? "Esqueleto SQL (sem valores)" : "Detalhe"}</div>
          {ehSql ? (
            <pre className="dp-sql-pre">{caso.detalhe}</pre>
          ) : (
            <div className="dp-caso-detalhe-texto">
              <span>{formatarDetalhe(caso.etapa, caso.detalhe)}</span>
              <code>{caso.detalhe}</code>
            </div>
          )}
        </div>
      )}

      {r && (r.memoria != null || r.cpu != null) && (
        <div className="dp-caso-recursos">
          <div className="dp-rotulo-peq">Recursos próximos (±1 min)</div>
          <div className="dp-caso-rec-linha">
            {r.memoria != null && (
              <span>
                Memória atelier <strong>{megas(r.memoria)}</strong>
                {r.memoria_total != null && <> ({megas(r.memoria_total)} com agentes)</>}
              </span>
            )}
            {r.cpu != null && (
              <span>
                CPU atelier <strong>{porcento(r.cpu)}</strong>
                {r.cpu_total != null && <> ({porcento(r.cpu_total)} com agentes)</>}
              </span>
            )}
          </div>
        </div>
      )}

      <div className="dp-gantt-bloco">
        <div className="dp-gantt-topo">
          <span className="dp-rotulo-peq">Cronologia na mesma janela (±1 s)</span>
          <span className="dp-gantt-escala">
            <span>−1 s</span>
            <span>início</span>
            <span>+{tempo(Math.max(10, caso.duracao_ms) + 1000)}</span>
          </span>
        </div>

        {carregando ? (
          <div className="dp-fraco">Procurando atividade simultânea…</div>
        ) : (
          <div className="dp-gantt">
            {/* Barra principal do caso selecionado */}
            <div className="dp-gantt-linha principal">
              <div className="dp-gantt-nome" title={caso.etapa}>
                <strong>{nomeDaEtapa(caso.etapa)}</strong>
                <span className="dp-gantt-dur">{tempo(caso.duracao_ms)}</span>
              </div>
              <div className="dp-gantt-trilho">
                <span
                  className="dp-gantt-barra principal"
                  style={{ left: `${barraPrincipal.esq}%`, width: `${barraPrincipal.larg}%` }}
                  title={`${nomeDaEtapa(caso.etapa)}: ${tempo(caso.duracao_ms)}`}
                />
              </div>
            </div>

            {mesmaMaquina.length === 0 ? (
              <div className="dp-gantt-vazio">Nenhum outro evento registrado nessa janela nesta máquina.</div>
            ) : (
              mesmaMaquina.slice(0, 14).map((j) => {
                const pos = posGantt(j.quando, j.duracao_ms);
                const k = chaveCaso(j);
                const rotuloCortado =
                  pos.cortouEsq || pos.cortouDir
                    ? `${pos.cortouEsq ? "← " : ""}${tempo(j.duracao_ms)}${pos.cortouDir ? " →" : ""}`
                    : tempo(j.duracao_ms);
                return (
                  <div key={k} className="dp-gantt-linha">
                    <div className="dp-gantt-nome" title={`${j.etapa}${j.detalhe ? ` · ${j.detalhe}` : ""}`}>
                      <span className="dp-gantt-etapa">{nomeDaEtapa(j.etapa)}</span>
                      <span className="dp-gantt-dur">{rotuloCortado}</span>
                    </div>
                    <div className="dp-gantt-trilho">
                      <span
                        className={`dp-gantt-barra${pos.cortouEsq ? " corta-esq" : ""}${pos.cortouDir ? " corta-dir" : ""}`}
                        style={{ left: `${pos.esq}%`, width: `${pos.larg}%` }}
                        title={`${nomeDaEtapa(j.etapa)} (${tempo(j.duracao_ms)})${j.detalhe ? `\n${j.detalhe}` : ""}`}
                      />
                    </div>
                  </div>
                );
              })
            )}

            {outraMaquina.length > 0 && (
              <details className="dp-outra-maquina">
                <summary>
                  {outraMaquina.length} {outraMaquina.length === 1 ? "evento" : "eventos"} de outro computador no mesmo horário (separado)
                </summary>
                <div className="dp-outra-lista">
                  {outraMaquina.slice(0, 8).map((j) => (
                    <div key={chaveCaso(j)} className="dp-junto">
                      <span>
                        {nomeDaEtapa(j.etapa)} <em className="dp-fraco">({j.maquina})</em>
                      </span>
                      <strong>{tempo(j.duracao_ms)}</strong>
                    </div>
                  ))}
                </div>
              </details>
            )}
          </div>
        )}

        <p className="dp-gantt-nota">
          Atividade registrada na mesma janela (±1 s); horários da tela podem variar até ~1 s por envio em lote.
        </p>
      </div>
    </div>
  );
}

export function DetalheEtapa({
  etapa,
  resumo,
  filtroBase,
  de,
  ate,
  abaOrigem,
  versaoDaLeitura,
  voltar,
}: {
  etapa: string;
  resumo: Etapa | null;
  filtroBase: FiltroConsulta;
  de: number;
  ate: number;
  abaOrigem: string;
  versaoDaLeitura: number;
  voltar: () => void;
}) {
  const [recorte, setRecorte] = useState<{ de: number; ate: number } | null>(null);
  const deEfetivo = recorte?.de ?? de;
  const ateEfetivo = recorte?.ate ?? ate;
  const duracaoMs = Math.max(1, ateEfetivo - deEfetivo);

  const graos = useMemo(() => graosDisponiveis(duracaoMs), [duracaoMs]);
  const [grao, setGrao] = useState<Grao>(() => (duracaoMs <= 48 * 3_600_000 ? "hora" : "dia"));

  // Garante que o grão selecionado continua válido ao mudar janela/recorte
  useEffect(() => {
    if (!graos.some((g) => g.id === grao)) {
      setGrao(graos[0].id);
    }
  }, [graos, grao]);

  // Limpa recorte interno se mudar de etapa ou janela principal
  useEffect(() => {
    setRecorte(null);
    setFiltroAssinatura(null);
  }, [etapa, de, ate]);

  const [dados, setDados] = useState<Serie | null>(null);
  const [carregando, setCarregando] = useState(true);
  const [filtroAssinatura, setFiltroAssinatura] = useState<string | null>(null);
  const [chaveSel, setChaveSel] = useState<string | null>(null);

  useEffect(() => {
    let vivo = true;
    setCarregando(true);
    const f: FiltroConsulta = {
      de: deEfetivo,
      ate: ateEfetivo,
      versao: filtroBase.versao,
      maquina: filtroBase.maquina,
    };
    lerEtapa(f, etapa, grao)
      .then((x) => {
        if (vivo) {
          setDados(x);
          setCarregando(false);
        }
      })
      .catch((e) => {
        if (vivo) setCarregando(false);
        falhou(e);
      });
    return () => {
      vivo = false;
    };
  }, [etapa, grao, deEfetivo, ateEfetivo, filtroBase.versao, filtroBase.maquina, versaoDaLeitura]);

  const assinaturas = useMemo(
    () => (dados ? agruparAssinaturas(etapa, dados.piores) : []),
    [etapa, dados],
  );

  const pioresVisiveis = useMemo(() => {
    if (!dados) return [];
    if (!filtroAssinatura) return dados.piores;
    return dados.piores.filter((c) => (c.detalhe ?? "").trim() === filtroAssinatura);
  }, [dados, filtroAssinatura]);

  // Seleciona automaticamente o 1º caso sempre que a lista muda e a chave atual não está mais nela
  useEffect(() => {
    if (!pioresVisiveis.length) {
      setChaveSel(null);
      return;
    }
    if (!chaveSel || !pioresVisiveis.some((c) => chaveCaso(c) === chaveSel)) {
      setChaveSel(chaveCaso(pioresVisiveis[0]));
    }
  }, [pioresVisiveis, chaveSel]);

  // Navegação por teclado ↑/↓ nos piores casos
  useEffect(() => {
    if (!pioresVisiveis.length) return;
    const aoTecla = (e: KeyboardEvent) => {
      const alvo = e.target as HTMLElement | null;
      if (alvo && (alvo.tagName === "INPUT" || alvo.tagName === "TEXTAREA" || alvo.isContentEditable)) return;
      if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
      e.preventDefault();
      const idx = pioresVisiveis.findIndex((c) => chaveCaso(c) === chaveSel);
      const atual = idx < 0 ? 0 : idx;
      const prox = e.key === "ArrowDown" ? Math.min(pioresVisiveis.length - 1, atual + 1) : Math.max(0, atual - 1);
      setChaveSel(chaveCaso(pioresVisiveis[prox]));
    };
    window.addEventListener("keydown", aoTecla);
    return () => window.removeEventListener("keydown", aoTecla);
  }, [pioresVisiveis, chaveSel]);

  const casoSelecionado = useMemo(
    () => pioresVisiveis.find((c) => chaveCaso(c) === chaveSel) ?? pioresVisiveis[0] ?? null,
    [pioresVisiveis, chaveSel],
  );

  const ehSql = etapa === "sqlite.lenta";
  const ehAgente = etapa.startsWith("agente.");

  return (
    <div className="dp-detalhe-etapa">
      {/* Cabeçalho da etapa */}
      <div className="dp-detalhe-topo">
        <div className="dp-detalhe-trilha">
          <button type="button" className="btn" onClick={voltar}>
            <ArrowLeft size={14} /> Voltar para {abaOrigem}
          </button>
          <div className="dp-detalhe-titulos">
            <h2>{nomeDaEtapa(etapa)}</h2>
            <code className="dp-chave-tecnica">{etapa}</code>
          </div>
        </div>

        <div className="dp-detalhe-acoes">
          {graos.length > 1 && (
            <div className="dp-segmento compacto" role="group" aria-label="Grão da série">
              {graos.map((g) => (
                <button
                  key={g.id}
                  type="button"
                  className={grao === g.id ? "ligado" : ""}
                  aria-pressed={grao === g.id}
                  onClick={() => setGrao(g.id)}
                >
                  {g.rotulo}
                </button>
              ))}
            </div>
          )}
          <button
            type="button"
            className="btn"
            disabled={!dados}
            onClick={() =>
              dados &&
              copiarTexto(
                gerarDiagnosticoEtapa({
                  etapa,
                  resumo,
                  serie: dados.serie,
                  piores: dados.piores,
                  de: deEfetivo,
                  ate: ateEfetivo,
                  versao: filtroBase.versao || undefined,
                  maquina: filtroBase.maquina || undefined,
                }),
                "Detalhe da etapa copiado para a área de transferência.",
              )
            }
          >
            <Copy size={13} /> Copiar este detalhe
          </button>
        </div>
      </div>

      {/* Resumo comparativo */}
      {resumo && (
        <div className="dp-resumo-etapa">
          <div className="dp-kpi">
            <span>Mediana</span>
            <strong>{tempo(resumo.mediana)}</strong>
            {resumo.antes && <small>antes {tempo(resumo.antes.mediana)}</small>}
          </div>
          <div className="dp-kpi">
            <span>p95</span>
            <strong>{tempo(resumo.p95)}</strong>
            {resumo.antes && <small>antes {tempo(resumo.antes.p95)}</small>}
          </div>
          <div className="dp-kpi">
            <span>Pior</span>
            <strong>{tempo(resumo.pior)}</strong>
          </div>
          <div className="dp-kpi">
            <span>Execuções</span>
            <strong>{vezes(resumo.contagem)}</strong>
            {resumo.antes && <small>antes {vezes(resumo.antes.contagem)}</small>}
          </div>
        </div>
      )}

      {recorte && (
        <div className="dp-zoom-faixa">
          <span>
            Recorte na etapa: <strong>{quandoFoi(recorte.de, "diaHora")}</strong> a{" "}
            <strong>{quandoFoi(recorte.ate, "diaHora")}</strong>
          </span>
          <button type="button" className="chip" onClick={() => setRecorte(null)}>
            <X size={12} /> Voltar ao período
          </button>
        </div>
      )}

      {carregando && !dados ? (
        <div className="vazio-grande">Carregando evolução da etapa…</div>
      ) : !dados || !dados.serie.length ? (
        <div className="vazio-grande">Nenhuma ocorrência desta etapa neste intervalo.</div>
      ) : (
        <>
          {/* Gráfico de evolução mediana + p95 + barras de contagem */}
          <section className="dp-cartao">
            <div className="dp-cartao-topo">
              <h3>Tempo ao longo do período</h3>
              <span className="dp-resumo">Mediana, p95 e volume de amostras por intervalo</span>
            </div>
            <Grafico
              de={deEfetivo}
              ate={ateEfetivo}
              passo={PASSOS[grao]}
              escrever={tempo}
              altura={220}
              series={[
                { nome: "mediana", pontos: dados.serie.map((p) => ({ t: p.t, v: p.mediana })) },
                { nome: "p95", pontos: dados.serie.map((p) => ({ t: p.t, v: p.p95 })), tracejada: true },
              ]}
              contagens={dados.serie.map((p) => ({ t: p.t, n: p.contagem }))}
              aoSelecionarFaixa={(novoDe, novoAte) => setRecorte({ de: novoDe, ate: novoAte })}
              rotuloBalde={`por ${grao}`}
            />
            <details className="dp-numeros-detalhe">
              <summary>Ver números por intervalo ({dados.serie.length})</summary>
              <div className="dp-rolagem">
                <table className="dp-tabela">
                  <thead>
                    <tr>
                      <th>Começo</th>
                      <th className="num">Vezes</th>
                      <th className="num">Mediana</th>
                      <th className="num">p95</th>
                    </tr>
                  </thead>
                  <tbody>
                    {dados.serie.map((p) => (
                      <tr key={p.t}>
                        <td>{quandoFoi(p.t, "diaHora")}</td>
                        <td className="num">{vezes(p.contagem)}</td>
                        <td className="num">{tempo(p.mediana)}</td>
                        <td className="num">{tempo(p.p95)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </details>
          </section>

          {/* Resumo automático de assinaturas */}
          {assinaturas.length > 0 && (
            <section className="dp-cartao">
              <div className="dp-cartao-topo">
                <div className="dp-cartao-titulo-bloco">
                  <h3>{ehSql ? "Assinaturas SQL nos piores casos" : "Padrões nos piores casos"}</h3>
                  <span className="dp-resumo">
                    Amostra dos {dados.piores.length} piores casos{ehAgente ? " (agrupado por agente e partida)" : ""} — clique para filtrar
                  </span>
                </div>
                {filtroAssinatura && (
                  <button type="button" className="chip" onClick={() => setFiltroAssinatura(null)}>
                    <X size={12} /> Limpar filtro
                  </button>
                )}
              </div>
              <div className="dp-assinaturas">
                {assinaturas.slice(0, 8).map((a) => {
                  const ativa = filtroAssinatura === a.chave;
                  return (
                    <button
                      key={a.chave}
                      type="button"
                      className={`dp-assinatura-chip${ativa ? " ligada" : ""}`}
                      aria-pressed={ativa}
                      onClick={() => setFiltroAssinatura(ativa ? null : a.chave)}
                      title={a.rotulo}
                    >
                      <span className={ehSql ? "dp-ass-sql" : "dp-ass-texto"}>{a.rotulo}</span>
                      <span className="dp-ass-meta">
                        {a.contagem}× · até <strong>{tempo(a.piorMs)}</strong>
                      </span>
                    </button>
                  );
                })}
              </div>
            </section>
          )}

          {/* Piores casos + Contexto lado a lado (split 38/62) */}
          <section className="dp-split-casos">
            <div className="dp-cartao dp-casos-lista-box">
              <div className="dp-cartao-topo">
                <h3>Piores casos ({pioresVisiveis.length})</h3>
                <span className="dp-resumo">↑/↓ navega</span>
              </div>
              <div className="dp-casos-lista" role="listbox" aria-label="Piores casos">
                {pioresVisiveis.map((c) => {
                  const k = chaveCaso(c);
                  const ativo = casoSelecionado ? chaveCaso(casoSelecionado) === k : false;
                  return (
                    <button
                      key={k}
                      type="button"
                      role="option"
                      aria-selected={ativo}
                      className={`dp-caso-item${ativo ? " ativo" : ""}`}
                      onClick={() => setChaveSel(k)}
                    >
                      <div className="dp-caso-item-topo">
                        <strong className="dp-caso-item-dur">{tempo(c.duracao_ms)}</strong>
                        <span className="dp-caso-item-quando">{quandoFoi(c.quando, "diaHora")}</span>
                      </div>
                      <div className="dp-caso-item-sub">
                        <span className="dp-caso-item-det">
                          {c.detalhe ? (ehSql ? c.detalhe : formatarDetalhe(etapa, c.detalhe)) : `v${c.versao} · ${c.maquina}`}
                        </span>
                        <span className="dp-caso-item-ver">v{c.versao}</span>
                      </div>
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="dp-cartao dp-caso-contexto-box">
              {casoSelecionado ? (
                <PainelCaso caso={casoSelecionado} ehSql={ehSql} />
              ) : (
                <div className="dp-vazio-inline">Selecione um caso à esquerda para ver o contexto.</div>
              )}
            </div>
          </section>
        </>
      )}
    </div>
  );
}
