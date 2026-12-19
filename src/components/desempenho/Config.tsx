// Configurações → Desempenho: alinhada aos blocos e linhas estruturais da v0.4.6+.

import { useEffect, useState } from "react";
import { Activity, AlertTriangle, FolderOpen } from "lucide-react";
import { api, type Preferencias } from "../../api";
import { abrir, falhou } from "../../ui";
import { Interruptor } from "../Automacao";
import { BlocoConfig, LinhaConfig } from "../config/Estrutura";
import { bytesParaMegas, Geral, lerGeral, megas, vezes } from "./dados";
import "./desempenho.css";

const OPCOES_DIAS = [7, 30, 90] as const;
const OPCOES_MB = [50, 200, 500] as const;

function Numero({
  valor,
  minimo,
  sufixo,
  mudar,
}: {
  valor: number;
  minimo: number;
  sufixo: string;
  mudar: (v: number) => void;
}) {
  // grava ao sair do campo: digitando "45", o "4" não pode apagar os dias que passam disso
  const [texto, setTexto] = useState(String(valor));
  useEffect(() => {
    setTexto(String(valor));
  }, [valor]);

  const gravar = () => {
    const v = Math.max(minimo, Math.round(Number(texto) || valor));
    setTexto(String(v));
    if (v !== valor) mudar(v);
  };

  return (
    <span className="dp-cfg-num">
      <input
        type="number"
        className="campo"
        min={minimo}
        value={texto}
        onChange={(e) => setTexto(e.target.value)}
        onBlur={gravar}
        onKeyDown={(e) => e.key === "Enter" && gravar()}
      />
      <span className="dp-fraco">{sufixo}</span>
    </span>
  );
}

export function SecaoDesempenho({
  prefs,
  mudar,
  aoFechar,
}: {
  prefs: Preferencias;
  mudar: (d: Partial<Preferencias>) => void;
  aoFechar: () => void;
}) {
  const t = prefs.telemetria;
  const [info, setInfo] = useState<Geral | null>(null);

  useEffect(() => {
    let vivo = true;
    lerGeral({ dias: 1, versao: "", maquina: "" })
      .then((d) => {
        if (vivo) setInfo(d);
      })
      .catch(() => {});
    return () => {
      vivo = false;
    };
  }, [t.ativa, t.dias, t.max_mb]);

  const usadoMb = info ? info.bytes / 1_048_576 : 0;
  const tetoMb = Math.max(1, info?.max_mb ?? t.max_mb);
  const pctUso = Math.max(0, Math.min(100, (usadoMb / tetoMb) * 100));

  return (
    <>
      <BlocoConfig
        titulo="Coleta e retenção"
        descricao="Define se o atelier registra métricas locais e quanto tempo ou espaço pode ocupar em disco."
        alvo="Coleta e retenção"
        semPreenchimento
      >
        <LinhaConfig
          rotulo="Medir o desempenho local"
          descricao="Anota quanto demora cada etapa e, a cada 30 segundos, o uso de memória e processador."
          alvo="Medir o desempenho"
        >
          <Interruptor
            ligado={t.ativa}
            aoMudar={(ativa) => mudar({ telemetria: { ...t, ativa } })}
          />
        </LinhaConfig>

        <LinhaConfig
          rotulo="Prazo de retenção"
          descricao="Dias mais antigos que este prazo são removidos automaticamente."
          alvo="Prazo de retenção"
        >
          <div className="dp-cfg-controle">
            <div className="dp-cfg-chips">
              {OPCOES_DIAS.map((d) => (
                <button
                  key={d}
                  type="button"
                  className={`chip${t.dias === d ? " ligado" : ""}`}
                  aria-pressed={t.dias === d}
                  onClick={() => mudar({ telemetria: { ...t, dias: d } })}
                >
                  {d}d
                </button>
              ))}
            </div>
            <Numero
              valor={t.dias}
              minimo={1}
              sufixo="dias"
              mudar={(dias) => mudar({ telemetria: { ...t, dias } })}
            />
          </div>
        </LinhaConfig>

        <LinhaConfig
          rotulo="Teto de espaço em disco"
          descricao="Ao atingir este limite, os dias mais antigos saem primeiro."
          alvo="Teto de espaço"
        >
          <div className="dp-cfg-controle">
            <div className="dp-cfg-chips">
              {OPCOES_MB.map((mb) => (
                <button
                  key={mb}
                  type="button"
                  className={`chip${t.max_mb === mb ? " ligado" : ""}`}
                  aria-pressed={t.max_mb === mb}
                  onClick={() => mudar({ telemetria: { ...t, max_mb: mb } })}
                >
                  {mb} MB
                </button>
              ))}
            </div>
            <Numero
              valor={t.max_mb}
              minimo={1}
              sufixo="MB"
              mudar={(max_mb) => mudar({ telemetria: { ...t, max_mb } })}
            />
          </div>
        </LinhaConfig>
      </BlocoConfig>

      <BlocoConfig
        titulo="Armazenamento local e privacidade"
        descricao="Tudo fica apenas neste computador, sem nada do que você escreve: nem texto, nem título, nem nome de arquivo."
        alvo="Armazenamento local"
      >
        {info && (
          <div className="dp-cfg-uso">
            <div className="dp-cfg-uso-topo">
              <span>
                <strong>{bytesParaMegas(info.bytes)}</strong> de {megas(tetoMb)}
              </span>
              <span className="dp-fraco">
                {info.dias_gravados} {info.dias_gravados === 1 ? "dia guardado" : "dias guardados"}
              </span>
            </div>
            <div className="dp-cfg-barra" role="progressbar" aria-valuenow={Math.round(pctUso)} aria-valuemin={0} aria-valuemax={100}>
              <span style={{ width: `${Math.max(info.bytes > 0 ? 2 : 0, pctUso)}%` }} className={pctUso > 85 ? "alto" : ""} />
            </div>
          </div>
        )}

        {info && info.perdidos > 0 && (
          <div className="dp-aviso sutil" style={{ marginBottom: 0 }}>
            <AlertTriangle size={13} />
            <span>
              Desde que o app abriu, {vezes(info.perdidos)} medições se perderam por excesso no buffer.
            </span>
          </div>
        )}

        {info?.pasta && (
          <div className="cfg-caminho-linha">
            <code className="cfg-caminho-codigo" title={info.pasta}>
              {info.pasta}
            </code>
            <button
              type="button"
              className="btn"
              onClick={() => api.abrirPasta(info.pasta).catch(falhou)}
            >
              <FolderOpen size={14} /> Abrir pasta
            </button>
          </div>
        )}

        <div className="cfg-acoes">
          <button
            type="button"
            className="btn primario"
            onClick={() => {
              aoFechar();
              abrir({ v: "desempenho" });
            }}
          >
            <Activity size={14} /> Abrir tela de Desempenho
          </button>
        </div>
      </BlocoConfig>
    </>
  );
}
