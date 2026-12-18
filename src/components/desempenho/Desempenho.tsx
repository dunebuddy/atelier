// Desempenho: o que demora no atelier, o que piorou, e quanta memória e processador ele usa. Tudo lido dos arquivos
// deste computador (telemetria, no núcleo). Só se atualiza enquanto a tela está à vista.

import { useCallback, useEffect, useRef, useState } from "react";
import { Activity, Settings2 } from "lucide-react";
import { useVisivel } from "../../visivel";
import { DetalheEtapa } from "./DetalheEtapa";
import { Etapas } from "./Etapas";
import { Recursos } from "./Recursos";
import { Filtro, Geral, lerGeral, megas } from "./dados";
import "./desempenho.css";
import { Seletor } from "../Seletor";

const AO_VIVO_MS = 10_000;

export function Desempenho() {
  const [filtro, setFiltro] = useState<Filtro>({ dias: 7, versao: "", maquina: "" });
  const [dados, setDados] = useState<Geral | null>(null);
  const [erro, setErro] = useState<string | null>(null);
  const [leitura, setLeitura] = useState(0);
  const [etapa, setEtapa] = useState<string | null>(null);
  const visivel = useVisivel();
  // uma leitura por vez: com muitos dias guardados ela pode passar do intervalo
  const lendo = useRef<Filtro | null>(null);

  const ler = useCallback(() => {
    if (lendo.current === filtro) return;
    lendo.current = filtro;
    lerGeral(filtro)
      .then((d) => {
        if (lendo.current !== filtro) return;
        setDados(d);
        setErro(null);
        setLeitura((n) => n + 1);
      })
      .catch((e) => setErro(e.message))
      .finally(() => { if (lendo.current === filtro) lendo.current = null; });
  }, [filtro]);

  useEffect(() => {
    if (!visivel) return;
    ler();
    const t = window.setInterval(ler, AO_VIVO_MS);
    return () => window.clearInterval(t);
  }, [visivel, ler]);

  const periodo = (dias: number, nome: string) => (
    <button className={`chip${filtro.dias === dias ? " ligado" : ""}`} aria-pressed={filtro.dias === dias} onClick={() => setFiltro({ ...filtro, dias })}>{nome}</button>
  );

  return (
    <div className="vista desempenho">
      <div className="vista-cabeca">
        <span className="tipo-chip grande"><Activity size={22} /></span>
        <div style={{ flex: 1 }}>
          <h1>Desempenho</h1>
          <div className="vista-sub">Quanto demora cada parte do atelier e quanto ele usa da máquina. Nada disto sai deste computador.</div>
        </div>
        <button className="btn" onClick={() => window.dispatchEvent(new CustomEvent("atelier:config", { detail: "desempenho" }))}>
          <Settings2 size={14} /> Coleta
        </button>
      </div>

      <div className="dp-linha">
        {periodo(1, "24 horas")}
        {periodo(7, "7 dias")}
        {periodo(30, "30 dias")}
        <span className="dp-vao" />
        <label className="dp-filtro">Versão
          <Seletor className="campo" value={filtro.versao} aoMudar={(v) => setFiltro({ ...filtro, versao: v })}>
            <option value="">todas</option>
            {dados?.versoes.map((v) => <option key={v}>{v}</option>)}
          </Seletor>
        </label>
        <label className="dp-filtro">Computador
          <Seletor className="campo" value={filtro.maquina} aoMudar={(v) => setFiltro({ ...filtro, maquina: v })}>
            <option value="">todos</option>
            {dados?.maquinas.map((m) => <option key={m}>{m}</option>)}
          </Seletor>
        </label>
      </div>

      {erro && <div className="dp-aviso">Não consegui ler as medições: {erro}</div>}
      {dados && !dados.ativa && <div className="dp-aviso">A coleta está desligada: o que aparece é o que já estava guardado.</div>}

      {!dados ? !erro && <div className="vazio-grande">Lendo as medições…</div> : etapa ? (
        <DetalheEtapa etapa={etapa} filtro={filtro} de={dados.de} ate={dados.ate} versaoDaLeitura={leitura} voltar={() => setEtapa(null)} />
      ) : (
        <>
          <Recursos dados={dados} />
          <Etapas dados={dados} abrir={setEtapa} />
          <p className="dica dp-rodape">
            {dados.dias_gravados} {dados.dias_gravados === 1 ? "dia guardado" : "dias guardados"} ({megas(dados.bytes / 1048576)}), por até {dados.retencao_dias} dias, em <code>{dados.pasta}</code>.
            {dados.perdidos > 0 && <> Desde que o app abriu, {dados.perdidos} medições se perderam por excesso.</>}
          </p>
        </>
      )}
    </div>
  );
}
