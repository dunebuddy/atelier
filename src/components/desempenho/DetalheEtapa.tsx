// Uma etapa: a mediana e os 5% piores ao longo do tempo, e os piores casos, cada um com o que acontecia na mesma hora.

import { Fragment, useEffect, useState } from "react";
import { ArrowLeft, ChevronDown, ChevronRight } from "lucide-react";
import { falhou } from "../../ui";
import { Grafico } from "./Grafico";
import { Caso, Filtro, Grao, lerEtapa, lerVolta, megas, nomeDaEtapa, porcento, quandoFoi, Serie, tempo, vezes, Volta } from "./dados";

const PASSOS: Record<Grao, number> = { hora: 3_600_000, dia: 86_400_000, semana: 7 * 86_400_000 };

function EmVolta({ caso }: { caso: Caso }) {
  const [v, setV] = useState<Volta | null>(null);
  useEffect(() => { lerVolta(caso).then(setV).catch(falhou); }, [caso.quando, caso.duracao_ms]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!v) return <div className="dp-fraco">Procurando o que acontecia…</div>;
  const r = v.recursos;
  // o próprio caso não conta como "junto"
  const eu = v.junto.findIndex((j) => j.quando === caso.quando && j.etapa === caso.etapa && j.duracao_ms === caso.duracao_ms);
  const junto = v.junto.filter((_, i) => i !== eu);
  return (
    <div className="dp-volta">
      <div>
        Começou em <strong>{quandoFoi(caso.quando)}</strong>, na versão {caso.versao}, no computador {caso.maquina}
        {caso.detalhe && <> · <code>{caso.detalhe}</code></>}
      </div>
      {r.memoria != null && (
        <div>
          Naquela hora: memória do atelier {megas(r.memoria)}
          {r.memoria_total != null && <> ({megas(r.memoria_total)} com agentes e terminais)</>}
          {r.cpu != null && <> · processador {porcento(r.cpu)}</>}
          {r.cpu_total != null && <> ({porcento(r.cpu_total)} com agentes e terminais)</>}
        </div>
      )}
      <div className="dp-fraco">{junto.length ? "Ao mesmo tempo:" : "Nada mais foi medido nesse intervalo."}</div>
      {junto.slice(0, 12).map((j, i) => (
        <div key={i} className="dp-junto">
          <span>{nomeDaEtapa(j.etapa)}{j.detalhe && <code>{j.detalhe}</code>}</span>
          <strong>{tempo(j.duracao_ms)}</strong>
        </div>
      ))}
    </div>
  );
}

export function DetalheEtapa({ etapa, filtro, de, ate, versaoDaLeitura, voltar }: {
  etapa: string;
  filtro: Filtro;
  de: number;
  ate: number;
  /** muda a cada leitura ao vivo: relê a etapa junto */
  versaoDaLeitura: number;
  voltar: () => void;
}) {
  const [grao, setGrao] = useState<Grao>(filtro.dias <= 2 ? "hora" : "dia");
  const [d, setD] = useState<Serie | null>(null);
  const [aberto, setAberto] = useState<string | null>(null);
  useEffect(() => {
    let vivo = true;
    lerEtapa(filtro, etapa, grao).then((x) => vivo && setD(x)).catch(falhou);
    return () => { vivo = false; };
  }, [etapa, grao, filtro, versaoDaLeitura]);

  return (
    <>
      <div className="dp-linha">
        <button className="btn" onClick={voltar}><ArrowLeft size={14} /> Todas as etapas</button>
        <h2 title={etapa}>{nomeDaEtapa(etapa)}</h2>
        <span className="dp-vao" />
        {([["hora", "Por hora"], ["dia", "Por dia"], ["semana", "Por semana"]] as const).map(([id, nome]) => (
          <button key={id} className={`chip${grao === id ? " ligado" : ""}`} aria-pressed={grao === id} onClick={() => setGrao(id)}>{nome}</button>
        ))}
      </div>
      {!d ? null : !d.serie.length ? <div className="vazio-grande">Nada medido neste período.</div> : (
        <>
          <section className="dp-cartao">
            <h3>Tempo ao longo do período</h3>
            <Grafico de={de} ate={ate} passo={PASSOS[grao]} escrever={tempo} altura={210} series={[
              { nome: "mediana", pontos: d.serie.map((p) => ({ t: p.t, v: p.mediana })) },
              { nome: "5% piores", pontos: d.serie.map((p) => ({ t: p.t, v: p.p95 })) },
            ]} />
            <details>
              <summary>Ver os números</summary>
              <table className="dp-tabela">
                <thead><tr><th>Começo</th><th className="num">Vezes</th><th className="num">Mediana</th><th className="num">5% piores</th></tr></thead>
                <tbody>
                  {d.serie.map((p) => (
                    <tr key={p.t}><td>{quandoFoi(p.t)}</td><td className="num">{vezes(p.contagem)}</td><td className="num">{tempo(p.mediana)}</td><td className="num">{tempo(p.p95)}</td></tr>
                  ))}
                </tbody>
              </table>
            </details>
          </section>
          <div className="secao-titulo">Piores casos</div>
          <div className="dp-rolagem">
            <table className="dp-tabela">
              <thead><tr><th>Quando</th><th className="num">Demorou</th><th>Detalhe</th><th>Versão</th></tr></thead>
              <tbody>
                {d.piores.map((c, i) => {
                  const chave = `${c.quando}-${c.duracao_ms}-${i}`;
                  return (
                    <Fragment key={chave}>
                      <tr className={aberto === chave ? "aberta" : ""} onClick={() => setAberto(aberto === chave ? null : chave)}>
                        <td><button className="dp-nome" aria-expanded={aberto === chave}>{aberto === chave ? <ChevronDown size={13} /> : <ChevronRight size={13} />}{quandoFoi(c.quando)}</button></td>
                        <td className="num forte">{tempo(c.duracao_ms)}</td>
                        <td className="dp-detalhe">{c.detalhe ?? ""}</td>
                        <td>{c.versao}</td>
                      </tr>
                      {aberto === chave && <tr className="dp-aberta"><td colSpan={4}><EmVolta caso={c} /></td></tr>}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          </div>
        </>
      )}
    </>
  );
}
