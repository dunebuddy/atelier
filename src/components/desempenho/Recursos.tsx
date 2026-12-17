// Memória e processador do app ao longo do período: dois gráficos, cada um com a sua escala.

import { Grafico } from "./Grafico";
import { Geral, megas, porcento, PontoDeRecurso } from "./dados";

export function Recursos({ dados }: { dados: Geral }) {
  const { de, ate, recursos } = dados;
  const passo = Math.max(30_000, Math.floor((ate - de) / 240));
  const de_ = (campo: keyof PontoDeRecurso) => recursos.flatMap((p) => (p[campo] != null ? [{ t: p.t, v: p[campo] as number }] : []));
  const resumo = (campo: keyof PontoDeRecurso, pico: keyof PontoDeRecurso, escrever: (v: number) => string) => {
    const medias = de_(campo);
    if (!medias.length) return null;
    const media = medias.reduce((s, p) => s + p.v, 0) / medias.length;
    return <span className="dp-resumo">média {escrever(media)} · pico {escrever(Math.max(...de_(pico).map((p) => p.v)))}</span>;
  };
  if (!recursos.length) return null;
  return (
    <div className="dp-recursos">
      <section className="dp-cartao">
        <h3>Memória {resumo("memoria", "memoria_pico", megas)}</h3>
        <Grafico de={de} ate={ate} passo={passo} escrever={megas} series={[
          { nome: "atelier", pontos: de_("memoria") },
          { nome: "com agentes e terminais", pontos: de_("memoria_total") },
        ]} />
      </section>
      <section className="dp-cartao">
        <h3>Processador {resumo("cpu", "cpu_pico", porcento)}</h3>
        <Grafico de={de} ate={ate} passo={passo} escrever={porcento} series={[
          { nome: "atelier", pontos: de_("cpu") },
          { nome: "com agentes e terminais", pontos: de_("cpu_total") },
        ]} />
      </section>
    </div>
  );
}
