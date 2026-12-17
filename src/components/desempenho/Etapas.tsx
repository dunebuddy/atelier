// A visão geral: cada etapa com quantas vezes aconteceu, a mediana, os 5% piores e quanto mudou.

import { useState } from "react";
import { TrendingDown, TrendingUp } from "lucide-react";
import { Etapa, Geral, Grupo, grupoDaEtapa, nomeDaEtapa, quandoFoi, tempo, vezes } from "./dados";

type Ordem = "lentas" | "pioraram" | "usadas";
/** Daqui para cima (mediana 20% mais lenta) a etapa é apontada como piora. */
const PIOROU = 0.2;

function Mudou({ e }: { e: Etapa }) {
  if (e.mudou == null) return <span className="dp-fraco">—</span>;
  const pct = Math.round(e.mudou * 100);
  if (Math.abs(e.mudou) < PIOROU) return <span className="dp-fraco">igual{pct ? ` (${pct > 0 ? "+" : ""}${pct}%)` : ""}</span>;
  return e.mudou > 0
    ? <span className="dp-pior"><TrendingUp size={13} /> {pct}% mais lenta</span>
    : <span className="dp-melhor"><TrendingDown size={13} /> {-pct}% mais rápida</span>;
}

function comparacao(d: Geral) {
  const c = d.comparado_com;
  if (!c) return "sem com o que comparar";
  if (c.versao) return `comparado com a versão ${c.versao}`;
  return `comparado com o período anterior (${quandoFoi(c.de!, "dia")} a ${quandoFoi(c.ate!, "dia")})`;
}

export function Etapas({ dados, abrir }: { dados: Geral; abrir: (etapa: string) => void }) {
  const [ordem, setOrdem] = useState<Ordem>("lentas");
  const [grupo, setGrupo] = useState<Grupo | "">("");
  const lista = dados.etapas
    .filter((e) => !grupo || grupoDaEtapa(e.etapa) === grupo)
    .sort((a, b) =>
      ordem === "lentas" ? b.p95 - a.p95 : ordem === "usadas" ? b.contagem - a.contagem : (b.mudou ?? -Infinity) - (a.mudou ?? -Infinity));
  const pioraram = dados.etapas.filter((e) => (e.mudou ?? 0) >= PIOROU).sort((a, b) => b.mudou! - a.mudou!).slice(0, 4);

  const chip = <T,>(atual: T, valor: T, nome: string, mudar: (v: T) => void) => (
    <button className={`chip${atual === valor ? " ligado" : ""}`} aria-pressed={atual === valor} onClick={() => mudar(valor)}>{nome}</button>
  );

  return (
    <>
      {pioraram.length > 0 && (
        <>
          <div className="secao-titulo">O que piorou <span className="dp-fraco">({comparacao(dados)})</span></div>
          <div className="dp-pioraram">
            {pioraram.map((e) => (
              <button key={e.etapa} className="dp-cartao dp-piorou" onClick={() => abrir(e.etapa)}>
                <span className="dp-piorou-nome">{nomeDaEtapa(e.etapa)}</span>
                <span className="dp-piorou-numero">{tempo(e.antes!.mediana)} → {tempo(e.mediana)}</span>
                <Mudou e={e} />
              </button>
            ))}
          </div>
        </>
      )}

      <div className="secao-titulo">Etapas</div>
      <div className="dp-linha">
        {chip<Ordem>(ordem, "lentas", "Mais lentas", setOrdem)}
        {chip<Ordem>(ordem, "pioraram", "Que mais pioraram", setOrdem)}
        {chip<Ordem>(ordem, "usadas", "Mais frequentes", setOrdem)}
        <span className="dp-vao" />
        {chip<Grupo | "">(grupo, "", "Tudo", setGrupo)}
        {chip<Grupo | "">(grupo, "app", "App", setGrupo)}
        {chip<Grupo | "">(grupo, "agente", "Agentes", setGrupo)}
        {chip<Grupo | "">(grupo, "nucleo", "Núcleo", setGrupo)}
      </div>
      {!lista.length ? <div className="vazio-grande">Nada medido neste período.</div> : (
        <div className="dp-rolagem">
          <table className="dp-tabela">
            <thead>
              <tr><th>Etapa</th><th className="num">Vezes</th><th className="num" title="Metade das vezes foi mais rápida que isto">Mediana</th><th className="num" title="95 em cada 100 vezes foi mais rápida que isto">5% piores</th><th title={comparacao(dados)}>Mudança</th></tr>
            </thead>
            <tbody>
              {lista.map((e) => (
                <tr key={e.etapa} onClick={() => abrir(e.etapa)}>
                  <td><button className="dp-nome" title={e.etapa}>{nomeDaEtapa(e.etapa)}</button></td>
                  <td className="num">{vezes(e.contagem)}</td>
                  <td className="num">{tempo(e.mediana)}</td>
                  <td className="num forte">{tempo(e.p95)}</td>
                  <td><Mudou e={e} /></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </>
  );
}
