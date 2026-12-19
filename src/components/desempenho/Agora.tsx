// Faixa compacta "Agora": leitura ao vivo de GET /api/sistema (funciona mesmo com a coleta em disco desligada).

import { Cpu, MemoryStick } from "lucide-react";
import { bytesParaMegas, cpuComNucleos, MedidaSistema } from "./dados";

export function Agora({ medida }: { medida: MedidaSistema | null }) {
  if (!medida || medida.ram_maquina <= 0) {
    return (
      <section className="dp-agora dp-agora-vazio" aria-label="Estado agora">
        <span className="dp-agora-titulo">Agora</span>
        <span className="dp-fraco">Lendo uso da máquina…</span>
      </section>
    );
  }

  const sessoes = Object.values(medida.sessoes ?? {});
  const nSessoes = sessoes.length;
  const ramNucleo = Math.max(0, medida.nucleo || 0);
  const ramInterface = Math.max(0, medida.interface || 0);
  const ramSessoes = sessoes.reduce((s, x) => s + (x.ram || 0), 0);
  // Processos filhos diretos do app fora de núcleo/interface (se sessões já estiverem incluídas em `medida.ram`, usa o maior)
  const ramFilhos = Math.max(ramSessoes, Math.max(0, medida.ram - ramNucleo - ramInterface));
  const totalAtelier = ramNucleo + ramInterface + ramFilhos;

  const totalMaquina = medida.ram_maquina;
  const ramLivre = Math.min(totalMaquina, medida.ram_livre ?? Math.max(0, totalMaquina - totalAtelier));
  const ramOutros = Math.max(0, totalMaquina - ramLivre - totalAtelier);

  const pct = (b: number) => Math.max(0, Math.min(100, (b / totalMaquina) * 100));
  const pctNucleo = pct(ramNucleo);
  const pctInterface = pct(ramInterface);
  const pctFilhos = pct(ramFilhos);
  const pctOutros = Math.max(0, Math.min(100 - pctNucleo - pctInterface - pctFilhos, pct(ramOutros)));
  const pctLivre = pct(ramLivre);
  const apertado = pctLivre < 15;

  const cpuSessoes = sessoes.reduce((s, x) => s + (x.cpu || 0), 0);
  const cpuTotal = Math.max(medida.cpu || 0, cpuSessoes);

  return (
    <section className="dp-agora" aria-label="Uso de memória e processador agora">
      <div className="dp-agora-topo">
        <span className="dp-agora-titulo">
          <MemoryStick size={13} aria-hidden /> Agora
        </span>
        <span className="dp-agora-total">
          Memória da máquina: <strong>{bytesParaMegas(totalMaquina)}</strong>
        </span>
        <span className="dp-vao" />
        <span className="dp-agora-cpu" title="Uso médio de CPU do atelier nos últimos segundos">
          <Cpu size={13} aria-hidden />
          <span>CPU atelier</span>
          <strong>{cpuComNucleos(cpuTotal, true)}</strong>
        </span>
      </div>

      <div
        className={`dp-agora-barra${apertado ? " apertada" : ""}`}
        role="img"
        aria-label={`Núcleo ${bytesParaMegas(ramNucleo)}, Interface ${bytesParaMegas(ramInterface)}, Agentes e terminais ${bytesParaMegas(ramFilhos)}, Outros programas ${bytesParaMegas(ramOutros)}, Livre ${bytesParaMegas(ramLivre)}`}
      >
        {pctNucleo > 0 && (
          <span
            className="dp-seg nucleo"
            style={{ width: `${Math.max(0.8, pctNucleo)}%` }}
            title={`Núcleo: ${bytesParaMegas(ramNucleo)}`}
          />
        )}
        {pctInterface > 0 && (
          <span
            className="dp-seg interface"
            style={{ width: `${Math.max(0.8, pctInterface)}%` }}
            title={`Interface: ${bytesParaMegas(ramInterface)}`}
          />
        )}
        {pctFilhos > 0 && (
          <span
            className="dp-seg filhos"
            style={{ width: `${Math.max(0.8, pctFilhos)}%` }}
            title={`Agentes e terminais (${nSessoes} ${nSessoes === 1 ? "sessão" : "sessões"}): ${bytesParaMegas(ramFilhos)}`}
          />
        )}
        {pctOutros > 0 && (
          <span
            className="dp-seg outros"
            style={{ width: `${pctOutros}%` }}
            title={`Outros programas e sistema: ${bytesParaMegas(ramOutros)}`}
          />
        )}
      </div>

      <div className="dp-agora-legendas">
        <span className="dp-agora-item">
          <i className="dp-bolinha nucleo" />
          <span className="dp-agora-rotulo">Núcleo</span>
          <strong>{bytesParaMegas(ramNucleo)}</strong>
        </span>
        <span className="dp-agora-item">
          <i className="dp-bolinha interface" />
          <span className="dp-agora-rotulo">Interface</span>
          <strong>{bytesParaMegas(ramInterface)}</strong>
        </span>
        <span className="dp-agora-item">
          <i className="dp-bolinha filhos" />
          <span className="dp-agora-rotulo">
            Agentes e terminais
            {nSessoes > 0 && <em className="dp-agora-cont"> ({nSessoes})</em>}
          </span>
          <strong>{bytesParaMegas(ramFilhos)}</strong>
        </span>
        <span className="dp-agora-item">
          <i className="dp-bolinha outros" />
          <span className="dp-agora-rotulo">Outros</span>
          <strong>{bytesParaMegas(ramOutros)}</strong>
        </span>
        <span className={`dp-agora-item livre${apertado ? " apertado" : ""}`}>
          <i className="dp-bolinha livre" />
          <span className="dp-agora-rotulo">Livre na máquina</span>
          <strong>
            {bytesParaMegas(ramLivre)} ({Math.round(pctLivre)}%)
          </strong>
        </span>
      </div>
    </section>
  );
}
