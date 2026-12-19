// Comparador simétrico de versões A × B: faz duas leituras paralelas com o mesmo recorte de histórico
// (dias=3650) para comparar versões sem distorção de janela, sem tocar no backend Rust.

import { useEffect, useMemo, useState } from "react";
import { ArrowLeft, ArrowRight, TrendingDown, TrendingUp } from "lucide-react";
import { Seletor } from "../Seletor";
import {
  deltaTempo,
  Etapa,
  Geral,
  grupoDaEtapa,
  lerGeral,
  LIMIAR_VARIACAO,
  megas,
  MIN_AMOSTRAS_REGRESSAO,
  nomeDaEtapa,
  porcento,
  RUIDO_MS,
  tempo,
  vezes,
} from "./dados";

interface LinhaComparada {
  etapa: string;
  a: Etapa | null;
  b: Etapa | null;
  grupo: "ui" | "nucleo" | "agente";
}

function classificarDelta(a: number | null, b: number | null, nA: number, nB: number, ehTurno: boolean) {
  if (a == null || b == null || a <= 0) return { tipo: "neutro" as const, pct: null as number | null, delta: null as number | null, pequeno: false };
  const delta = b - a;
  const pct = Math.abs(delta) < RUIDO_MS ? 0 : delta / a;
  const pequeno = nA < MIN_AMOSTRAS_REGRESSAO || nB < MIN_AMOSTRAS_REGRESSAO;
  if (pequeno || ehTurno) return { tipo: "neutro" as const, pct, delta, pequeno };
  if (pct >= LIMIAR_VARIACAO && delta >= RUIDO_MS) return { tipo: "pior" as const, pct, delta, pequeno: false };
  if (pct <= -LIMIAR_VARIACAO && delta <= -RUIDO_MS) return { tipo: "melhor" as const, pct, delta, pequeno: false };
  return { tipo: "neutro" as const, pct, delta, pequeno: false };
}

function picoDe(d: Geral | null, campo: "memoria_pico" | "memoria_total_pico" | "cpu_pico" | "cpu_total_pico"): number | null {
  if (!d || !d.recursos.length) return null;
  const vals = d.recursos.map((p) => p[campo]).filter((v): v is number => typeof v === "number");
  return vals.length ? Math.max(...vals) : null;
}

export function Comparador({
  versoes,
  maquinas,
  estaMaquina,
  maquinaInicial,
  voltar,
}: {
  versoes: string[];
  maquinas: string[];
  estaMaquina?: string;
  maquinaInicial: string;
  voltar: () => void;
}) {
  const versaoAtual = typeof __VERSAO__ !== "undefined" ? __VERSAO__ : "";
  const padraoB = versoes.includes(versaoAtual) ? versaoAtual : (versoes[versoes.length - 1] ?? "");
  const padraoA = useMemo(() => {
    const idx = versoes.indexOf(padraoB);
    if (idx > 0) return versoes[idx - 1];
    return versoes.find((v) => v !== padraoB) ?? "";
  }, [versoes, padraoB]);

  const [verA, setVerA] = useState(padraoA);
  const [verB, setVerB] = useState(padraoB);
  const [maquina, setMaquina] = useState(maquinaInicial);
  const [dadosA, setDadosA] = useState<Geral | null>(null);
  const [dadosB, setDadosB] = useState<Geral | null>(null);
  const [carregando, setCarregando] = useState(false);
  const [erro, setErro] = useState<string | null>(null);

  useEffect(() => {
    if (versoes.length < 2 || !verA || !verB) return;
    let vivo = true;
    setCarregando(true);
    setErro(null);
    Promise.all([
      lerGeral({ dias: 3650, versao: verA, maquina }),
      lerGeral({ dias: 3650, versao: verB, maquina }),
    ])
      .then(([a, b]) => {
        if (!vivo) return;
        setDadosA(a);
        setDadosB(b);
        setCarregando(false);
      })
      .catch((e: Error) => {
        if (!vivo) return;
        setErro(e.message);
        setCarregando(false);
      });
    return () => {
      vivo = false;
    };
  }, [verA, verB, maquina, versoes.length]);

  const secoes = useMemo(() => {
    if (!dadosA || !dadosB) return [] as { titulo: string; linhas: LinhaComparada[] }[];
    const mapaA = new Map(dadosA.etapas.map((e) => [e.etapa, e]));
    const mapaB = new Map(dadosB.etapas.map((e) => [e.etapa, e]));
    const nomes = new Set<string>([...mapaA.keys(), ...mapaB.keys()]);

    const todas: LinhaComparada[] = [...nomes].map((etapa) => {
      const g = grupoDaEtapa(etapa);
      return {
        etapa,
        a: mapaA.get(etapa) ?? null,
        b: mapaB.get(etapa) ?? null,
        grupo: g === "app" ? "ui" : g === "agente" ? "agente" : "nucleo",
      };
    });

    const ordenar = (lista: LinhaComparada[]) =>
      lista.sort((x, y) => {
        const px = Math.max(x.a?.p95 ?? 0, x.b?.p95 ?? 0);
        const py = Math.max(y.a?.p95 ?? 0, y.b?.p95 ?? 0);
        return py - px;
      });

    return [
      { titulo: "Interface & Ditado", linhas: ordenar(todas.filter((l) => l.grupo === "ui")) },
      { titulo: "Banco e Núcleo", linhas: ordenar(todas.filter((l) => l.grupo === "nucleo")) },
      { titulo: "Agentes", linhas: ordenar(todas.filter((l) => l.grupo === "agente")) },
    ].filter((s) => s.linhas.length > 0);
  }, [dadosA, dadosB]);

  if (versoes.length < 2) {
    return (
      <div className="dp-comparador">
        <div className="dp-detalhe-trilha">
          <button type="button" className="btn" onClick={voltar}>
            <ArrowLeft size={14} /> Voltar
          </button>
          <h2>Comparar versões</h2>
        </div>
        <div className="dp-cartao dp-vazio-bloco">
          Ainda há medições de apenas {versoes.length === 1 ? `1 versão (${versoes[0]})` : "nenhuma versão"} gravadas neste computador.
          Assim que você usar uma nova versão, o comparador lado a lado ficará disponível aqui.
        </div>
      </div>
    );
  }

  const picoMemA = picoDe(dadosA, "memoria_pico");
  const picoMemB = picoDe(dadosB, "memoria_pico");
  const picoCpuA = picoDe(dadosA, "cpu_pico");
  const picoCpuB = picoDe(dadosB, "cpu_pico");

  return (
    <div className="dp-comparador">
      <div className="dp-detalhe-topo">
        <div className="dp-detalhe-trilha">
          <button type="button" className="btn" onClick={voltar}>
            <ArrowLeft size={14} /> Voltar
          </button>
          <div>
            <h2>Comparar versões</h2>
            <div className="dp-resumo">Compara todo o histórico guardado de cada versão de forma simétrica.</div>
          </div>
        </div>
      </div>

      <div className="dp-cartao dp-comp-controles">
        <label className="dp-filtro">
          Base (A)
          <Seletor className="campo" value={verA} aoMudar={setVerA} aria-label="Versão base A">
            {versoes.map((v) => (
              <option key={v} value={v}>
                {v === versaoAtual ? `${v} (atual)` : v}
              </option>
            ))}
          </Seletor>
        </label>
        <ArrowRight size={14} className="dp-fraco" aria-hidden />
        <label className="dp-filtro">
          Comparada (B)
          <Seletor className="campo" value={verB} aoMudar={setVerB} aria-label="Versão comparada B">
            {versoes.map((v) => (
              <option key={v} value={v}>
                {v === versaoAtual ? `${v} (atual)` : v}
              </option>
            ))}
          </Seletor>
        </label>
        {maquinas.length > 1 && (
          <>
            <span className="dp-vao" />
            <label className="dp-filtro">
              Computador
              <Seletor className="campo" value={maquina} aoMudar={setMaquina} aria-label="Computador">
                <option value="">todos</option>
                {maquinas.map((m) => (
                  <option key={m} value={m}>
                    {m === estaMaquina ? `${m} (este computador)` : m}
                  </option>
                ))}
              </Seletor>
            </label>
          </>
        )}
      </div>

      {erro && <div className="dp-aviso">Não consegui carregar a comparação: {erro}</div>}

      {carregando ? (
        <div className="vazio-grande">Comparando v{verA} e v{verB}…</div>
      ) : dadosA && dadosB ? (
        <>
          {/* Resumo de picos de recursos por versão */}
          <div className="dp-comp-recursos">
            <div className="dp-cartao dp-kpi">
              <span>Pico de memória (atelier)</span>
              <strong>
                {picoMemA != null ? megas(picoMemA) : "—"} → {picoMemB != null ? megas(picoMemB) : "—"}
              </strong>
              <small>v{verA} → v{verB}</small>
            </div>
            <div className="dp-cartao dp-kpi">
              <span>Pico de CPU (atelier)</span>
              <strong>
                {picoCpuA != null ? porcento(picoCpuA) : "—"} → {picoCpuB != null ? porcento(picoCpuB) : "—"}
              </strong>
              <small>v{verA} → v{verB}</small>
            </div>
          </div>

          {secoes.map((sec) => (
            <section key={sec.titulo} className="dp-cartao">
              <div className="dp-cartao-topo">
                <h3>{sec.titulo}</h3>
                <span className="dp-resumo">Destaque de variação exige n ≥ {MIN_AMOSTRAS_REGRESSAO} dos dois lados e ≥ 20%</span>
              </div>
              <div className="dp-rolagem">
                <table className="dp-tabela dp-tabela-comp">
                  <thead>
                    <tr>
                      <th>Etapa</th>
                      <th className="num">Mediana A → B</th>
                      <th className="num">Δ Mediana</th>
                      <th className="num">p95 A → B</th>
                      <th className="num">Δ p95</th>
                      <th className="num">n (A / B)</th>
                    </tr>
                  </thead>
                  <tbody>
                    {sec.linhas.map((l) => {
                      const ehTurno = l.etapa === "agente.turno";
                      const nA = l.a?.contagem ?? 0;
                      const nB = l.b?.contagem ?? 0;
                      const dMed = classificarDelta(l.a?.mediana ?? null, l.b?.mediana ?? null, nA, nB, ehTurno);
                      const dP95 = classificarDelta(l.a?.p95 ?? null, l.b?.p95 ?? null, nA, nB, ehTurno);
                      const renderDelta = (d: ReturnType<typeof classificarDelta>) => {
                        if (d.delta == null) return <span className="dp-fraco">—</span>;
                        const pct = d.pct != null ? `${d.pct > 0 ? "+" : ""}${Math.round(d.pct * 100)}%` : "";
                        if (d.tipo === "pior") {
                          return (
                            <span className="dp-pior">
                              <TrendingUp size={12} /> {deltaTempo(d.delta)} <small>({pct})</small>
                            </span>
                          );
                        }
                        if (d.tipo === "melhor") {
                          return (
                            <span className="dp-melhor">
                              <TrendingDown size={12} /> {deltaTempo(d.delta)} <small>({pct})</small>
                            </span>
                          );
                        }
                        return (
                          <span className={d.pequeno ? "dp-amostra-pequena" : "dp-fraco"}>
                            {deltaTempo(d.delta)}
                            {pct && <small> ({pct})</small>}
                          </span>
                        );
                      };

                      return (
                        <tr key={l.etapa} className="dp-linha-estatica">
                          <td title={l.etapa}>{nomeDaEtapa(l.etapa)}</td>
                          <td className="num">
                            {l.a ? tempo(l.a.mediana) : "—"} → <strong>{l.b ? tempo(l.b.mediana) : "—"}</strong>
                          </td>
                          <td className="num">{renderDelta(dMed)}</td>
                          <td className="num">
                            {l.a ? tempo(l.a.p95) : "—"} → <strong>{l.b ? tempo(l.b.p95) : "—"}</strong>
                          </td>
                          <td className="num">{renderDelta(dP95)}</td>
                          <td className="num dp-fraco">
                            {vezes(nA)} / {vezes(nB)}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </section>
          ))}
        </>
      ) : null}
    </div>
  );
}
