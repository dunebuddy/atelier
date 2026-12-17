// Configurações → Desempenho: ligar e desligar a coleta e dizer quanto guardar.

import { useState } from "react";
import { Activity } from "lucide-react";
import { Preferencias } from "../../api";
import { abrir } from "../../ui";

function Numero({ valor, minimo, mudar }: { valor: number; minimo: number; mudar: (v: number) => void }) {
  // grava ao sair do campo: digitando "45", o "4" não pode apagar os dias que passam disso
  const [texto, setTexto] = useState(String(valor));
  const gravar = () => {
    const v = Math.max(minimo, Math.round(Number(texto) || valor));
    setTexto(String(v));
    if (v !== valor) mudar(v);
  };
  return <input type="number" min={minimo} value={texto} onChange={(e) => setTexto(e.target.value)} onBlur={gravar} onKeyDown={(e) => e.key === "Enter" && gravar()} />;
}

export function SecaoDesempenho({ prefs, mudar, aoFechar }: { prefs: Preferencias; mudar: (d: Partial<Preferencias>) => void; aoFechar: () => void }) {
  const t = prefs.telemetria;
  return (
    <>
      <h3>Desempenho</h3>
      <p className="dica">
        O atelier anota quanto demora cada etapa (abrir, ler, responder) e, a cada meio minuto, quanta memória e processador usa.
        Fica só neste computador, sem nada do que você escreve: nem texto, nem título, nem nome de arquivo.
      </p>
      <label className="menu-item" style={{ cursor: "pointer", paddingLeft: 0 }}>
        <input type="checkbox" checked={t.ativa} style={{ accentColor: "var(--acento)" }} onChange={(e) => mudar({ telemetria: { ...t, ativa: e.target.checked } })} />
        Medir o desempenho
      </label>
      <div className="auto-campos" style={{ marginTop: 10 }}>
        <label>Guardar por <Numero valor={t.dias} minimo={1} mudar={(dias) => mudar({ telemetria: { ...t, dias } })} /> dias</label>
        <label>até <Numero valor={t.max_mb} minimo={1} mudar={(max_mb) => mudar({ telemetria: { ...t, max_mb } })} /> MB</label>
      </div>
      <p className="dica">Passando do prazo ou do tamanho, os dias mais velhos são apagados.</p>
      <button className="btn primario" onClick={() => { aoFechar(); abrir({ v: "desempenho" }); }}>
        <Activity size={14} /> Abrir a tela de desempenho
      </button>
    </>
  );
}
