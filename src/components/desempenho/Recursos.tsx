// Aba Máquina: Memória e Processador em 2 gráficos empilhados em largura total,
// com eixo X e mira vertical sincronizados, toggle Só o atelier vs Com agentes e terminais,
// envelope de picos, selo de deriva (drift) e exibição em núcleos de CPU.

import { useEffect, useMemo, useState } from "react";
import { TrendingDown, TrendingUp } from "lucide-react";
import { Grafico, PontoGrafico, SerieDoGrafico } from "./Grafico";
import {
  bytesParaMegas,
  calcularDeriva,
  cpuComNucleos,
  Geral,
  MedidaSistema,
  megas,
  passoRecursos,
  porcento,
  quandoFoi,
  tamanhoBaldeTexto,
} from "./dados";

/** Teto redondo para o eixo de memória: abaixo de 1 GB usa MB redondos; acima, múltiplos limpos de 1024 MB (GB). */
function tetoMemoria(mb: number): number {
  if (mb <= 0) return 256;
  if (mb < 1024) {
    return [64, 128, 256, 512, 1024].find((x) => x >= mb) ?? 1024;
  }
  const gb = mb / 1024;
  const base = 10 ** Math.floor(Math.log10(gb));
  const gbRedondo = [1, 2, 2.5, 4, 5, 6, 8, 10].map((k) => k * base).find((x) => x >= gb) ?? Math.ceil(gb);
  return gbRedondo * 1024;
}

export function Recursos({
  dados,
  sistema,
  estaMaquinaFiltrada,
  incluirFilhos,
  setIncluirFilhos,
  mostrarPicos,
  setMostrarPicos,
  aoDarZoom,
}: {
  dados: Geral;
  sistema: MedidaSistema | null;
  estaMaquinaFiltrada: boolean;
  incluirFilhos: boolean;
  setIncluirFilhos: (v: boolean) => void;
  mostrarPicos: boolean;
  setMostrarPicos: (v: boolean) => void;
  aoDarZoom: (de: number, ate: number) => void;
}) {
  const { de, ate, recursos } = dados;
  const [miraTempo, setMiraTempo] = useState<number | null>(null);
  const [miraFixa, setMiraFixa] = useState(false);

  // Esc solta a mira sincronizada
  useEffect(() => {
    if (!miraFixa) return;
    const aoTecla = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setMiraFixa(false);
        setMiraTempo(null);
      }
    };
    window.addEventListener("keydown", aoTecla);
    return () => window.removeEventListener("keydown", aoTecla);
  }, [miraFixa]);

  const passo = passoRecursos(de, ate);
  const baldeRotulo = `baldes de ${tamanhoBaldeTexto(passo)}`;
  const deriva = useMemo(() => calcularDeriva(recursos, passo), [recursos, passo]);

  const memAtelier: PontoGrafico[] = useMemo(
    () =>
      recursos.flatMap((p) =>
        p.memoria != null ? [{ t: p.t, v: p.memoria, pico: p.memoria_pico }] : [],
      ),
    [recursos],
  );
  const memTotal: PontoGrafico[] = useMemo(
    () =>
      recursos.flatMap((p) =>
        p.memoria_total != null ? [{ t: p.t, v: p.memoria_total, pico: p.memoria_total_pico }] : [],
      ),
    [recursos],
  );
  const cpuAtelier: PontoGrafico[] = useMemo(
    () =>
      recursos.flatMap((p) =>
        p.cpu != null ? [{ t: p.t, v: p.cpu, pico: p.cpu_pico }] : [],
      ),
    [recursos],
  );
  const cpuTotal: PontoGrafico[] = useMemo(
    () =>
      recursos.flatMap((p) =>
        p.cpu_total != null ? [{ t: p.t, v: p.cpu_total, pico: p.cpu_total_pico }] : [],
      ),
    [recursos],
  );

  const mapaRec = useMemo(() => {
    const m = new Map<number, (typeof recursos)[number]>();
    for (const p of recursos) m.set(p.t, p);
    return m;
  }, [recursos]);

  if (!recursos.length) {
    return (
      <div className="vazio-grande">
        Nenhuma amostra de memória ou processador neste período.
      </div>
    );
  }

  const picoMemAtelier = memAtelier.reduce((m, p) => Math.max(m, p.pico ?? p.v), 0);
  const picoMemTotal = memTotal.reduce((m, p) => Math.max(m, p.pico ?? p.v), 0);
  const picoCpuAtelier = cpuAtelier.reduce((m, p) => Math.max(m, p.pico ?? p.v), 0);
  const picoCpuTotal = cpuTotal.reduce((m, p) => Math.max(m, p.pico ?? p.v), 0);

  // Atual via /api/sistema (apenas quando estamos olhando este computador)
  const atualMemAtelier = estaMaquinaFiltrada && sistema ? sistema.nucleo + sistema.interface : null;
  const atualCpuAtelier = estaMaquinaFiltrada && sistema ? sistema.cpu : null;

  const seriesMemoria: SerieDoGrafico[] = [
    { nome: "Só o atelier", pontos: memAtelier, mostrarPicos },
    ...(incluirFilhos && memTotal.length > 0
      ? [{ nome: "Com agentes e terminais", pontos: memTotal, tracejada: true, mostrarPicos }]
      : []),
  ];

  const seriesCpu: SerieDoGrafico[] = [
    { nome: "Atelier", pontos: cpuAtelier, mostrarPicos },
    ...(cpuTotal.length > 0
      ? [{ nome: "Com agentes e terminais", pontos: cpuTotal, tracejada: true, mostrarPicos }]
      : []),
  ];

  const aoMover = (t: number | null) => {
    if (!miraFixa) setMiraTempo(t);
  };
  const aoFixar = (t: number | null) => {
    if (t == null) {
      setMiraFixa(false);
      setMiraTempo(null);
    } else {
      setMiraTempo(t);
      setMiraFixa(true);
    }
  };

  return (
    <div className="dp-maquina">
      {/* Memória */}
      <section className="dp-cartao dp-cartao-largo">
        <div className="dp-cartao-topo">
          <div className="dp-cartao-titulo-bloco">
            <h3>Memória</h3>
            <div className="dp-metricas-inline">
              {atualMemAtelier != null && (
                <span>
                  atual <strong>{bytesParaMegas(atualMemAtelier)}</strong>
                </span>
              )}
              <span>
                pico atelier <strong>{megas(picoMemAtelier)}</strong>
              </span>
              {incluirFilhos && picoMemTotal > 0 && (
                <span>
                  pico total <strong>{megas(picoMemTotal)}</strong>
                </span>
              )}
              {deriva.status === "subindo" && (
                <span
                  className="dp-selo-deriva subindo"
                  title={`Estimativa por regressão linear no último trecho contínuo (${deriva.horas.toFixed(1)} h, ~+${Math.round(deriva.deltaMb)} MB)`}
                >
                  <TrendingUp size={12} /> Tendência +{deriva.mbPorHora.toFixed(1)} MB/h (estimativa)
                </span>
              )}
              {deriva.status === "caindo" && (
                <span
                  className="dp-selo-deriva estavel"
                  title={`Estimativa no último trecho contínuo (${deriva.horas.toFixed(1)} h)`}
                >
                  <TrendingDown size={12} /> Tendência {deriva.mbPorHora.toFixed(1)} MB/h
                </span>
              )}
              {deriva.status === "estavel" && (
                <span
                  className="dp-selo-deriva estavel"
                  title={`Memória do atelier sem crescimento sustentado no último trecho contínuo (${deriva.horas.toFixed(1)} h)`}
                >
                  Estável
                </span>
              )}
            </div>
          </div>

          <div className="dp-controles-cartao">
            <div className="dp-segmento compacto" role="group" aria-label="Escopo da memória">
              <button
                type="button"
                className={!incluirFilhos ? "ligado" : ""}
                aria-pressed={!incluirFilhos}
                onClick={() => setIncluirFilhos(false)}
              >
                Só o atelier
              </button>
              <button
                type="button"
                className={incluirFilhos ? "ligado" : ""}
                aria-pressed={incluirFilhos}
                onClick={() => setIncluirFilhos(true)}
              >
                Com agentes e terminais
              </button>
            </div>
            <button
              type="button"
              className={`chip${mostrarPicos ? " ligado" : ""}`}
              aria-pressed={mostrarPicos}
              onClick={() => setMostrarPicos(!mostrarPicos)}
            >
              Picos
            </button>
          </div>
        </div>

        <Grafico
          de={de}
          ate={ate}
          passo={passo}
          escrever={megas}
          calcularTeto={tetoMemoria}
          altura={210}
          series={seriesMemoria}
          miraTempo={miraTempo}
          miraFixa={miraFixa}
          aoMoverMira={aoMover}
          aoFixarMira={aoFixar}
          aoSelecionarFaixa={aoDarZoom}
          rotuloBalde={baldeRotulo}
          extraDica={
            incluirFilhos
              ? (t) => {
                  const p = mapaRec.get(t);
                  if (!p || p.memoria == null || p.memoria_total == null) return null;
                  const diff = Math.max(0, p.memoria_total - p.memoria);
                  return { rotulo: "Agentes e terminais (média)", valor: megas(diff) };
                }
              : undefined
          }
        />

        <details className="dp-numeros-detalhe">
          <summary>Ver números de memória ({recursos.length} baldes)</summary>
          <div className="dp-rolagem">
            <table className="dp-tabela">
              <thead>
                <tr>
                  <th>Início do balde</th>
                  <th className="num">Atelier</th>
                  <th className="num">Pico atelier</th>
                  <th className="num">Com agentes</th>
                  <th className="num">Pico total</th>
                </tr>
              </thead>
              <tbody>
                {recursos.map((p) => (
                  <tr key={p.t}>
                    <td>{quandoFoi(p.t, "diaHora")}</td>
                    <td className="num">{p.memoria != null ? megas(p.memoria) : "—"}</td>
                    <td className="num">{p.memoria_pico != null ? megas(p.memoria_pico) : "—"}</td>
                    <td className="num">{p.memoria_total != null ? megas(p.memoria_total) : "—"}</td>
                    <td className="num">{p.memoria_total_pico != null ? megas(p.memoria_total_pico) : "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      </section>

      {/* Processador */}
      <section className="dp-cartao dp-cartao-largo">
        <div className="dp-cartao-topo">
          <div className="dp-cartao-titulo-bloco">
            <h3>Processador</h3>
            <div className="dp-metricas-inline">
              {atualCpuAtelier != null && (
                <span>
                  atual <strong>{cpuComNucleos(atualCpuAtelier, estaMaquinaFiltrada)}</strong>
                </span>
              )}
              <span>
                pico atelier <strong>{cpuComNucleos(picoCpuAtelier, estaMaquinaFiltrada)}</strong>
              </span>
              {picoCpuTotal > 0 && (
                <span>
                  pico total <strong>{cpuComNucleos(picoCpuTotal, estaMaquinaFiltrada)}</strong>
                </span>
              )}
            </div>
          </div>
        </div>

        <Grafico
          de={de}
          ate={ate}
          passo={passo}
          escrever={porcento}
          escreverDica={(v) => cpuComNucleos(v, estaMaquinaFiltrada)}
          altura={195}
          series={seriesCpu}
          miraTempo={miraTempo}
          miraFixa={miraFixa}
          aoMoverMira={aoMover}
          aoFixarMira={aoFixar}
          aoSelecionarFaixa={aoDarZoom}
          rotuloBalde={baldeRotulo}
          extraDica={(t) => {
            const p = mapaRec.get(t);
            if (!p || p.cpu == null || p.cpu_total == null) return null;
            const diff = Math.max(0, p.cpu_total - p.cpu);
            return { rotulo: "Agentes e terminais (média)", valor: cpuComNucleos(diff, estaMaquinaFiltrada) };
          }}
        />

        <details className="dp-numeros-detalhe">
          <summary>Ver números de processador ({recursos.length} baldes)</summary>
          <div className="dp-rolagem">
            <table className="dp-tabela">
              <thead>
                <tr>
                  <th>Início do balde</th>
                  <th className="num">Atelier</th>
                  <th className="num">Pico atelier</th>
                  <th className="num">Com agentes</th>
                  <th className="num">Pico total</th>
                </tr>
              </thead>
              <tbody>
                {recursos.map((p) => (
                  <tr key={p.t}>
                    <td>{quandoFoi(p.t, "diaHora")}</td>
                    <td className="num">{p.cpu != null ? cpuComNucleos(p.cpu, estaMaquinaFiltrada) : "—"}</td>
                    <td className="num">{p.cpu_pico != null ? cpuComNucleos(p.cpu_pico, estaMaquinaFiltrada) : "—"}</td>
                    <td className="num">{p.cpu_total != null ? cpuComNucleos(p.cpu_total, estaMaquinaFiltrada) : "—"}</td>
                    <td className="num">{p.cpu_total_pico != null ? cpuComNucleos(p.cpu_total_pico, estaMaquinaFiltrada) : "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </details>
      </section>
    </div>
  );
}
