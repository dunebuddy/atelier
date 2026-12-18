import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, Pause, Play, Settings } from "lucide-react";
import { api, type EstadoRedeUi } from "../api";
import { avisar, falhou } from "../ui";
import { Popover, usePopover } from "./Popover";
import "../redeEstilos.css";

function rotuloRota(rota: string | null | undefined): string {
  if (!rota) return "";
  const r = rota.toLowerCase();
  if (r === "tailscale") return "Tailscale";
  if (r === "lan") return "LAN";
  if (r === "cgnat") return "CGNAT";
  return rota;
}

function rotuloPendencias(n: number): string {
  return `${n} ${n === 1 ? "pendência" : "pendências"}`;
}

/** Indicador discreto da Rede Pessoal na barra de status. Oculto por completo quando a rede está desligada ou indisponível. */
export function IndicadorRede() {
  const [estado, setEstado] = useState<EstadoRedeUi | null>(null);
  const [alternando, setAlternando] = useState(false);
  const pop = usePopover();

  const carregar = useCallback(() => {
    api
      .redeEstado()
      .then((res) => setEstado(res))
      .catch(() => {
        // Silencioso na barra de status se o núcleo ainda estiver subindo ou offline
      });
  }, []);

  useEffect(() => {
    carregar();
    const aoEvento = () => carregar();
    const aoFoco = () => {
      if (!document.hidden) carregar();
    };
    window.addEventListener("atelier:rede", aoEvento);
    window.addEventListener("focus", aoFoco);
    return () => {
      window.removeEventListener("atelier:rede", aoEvento);
      window.removeEventListener("focus", aoFoco);
    };
  }, [carregar]);

  // 100% opt-in: zero poluição visual quando desligada ou sem feature `rede`
  if (!estado || estado.estado === "desligada") return null;

  const outrosAtivos = estado.dispositivos.filter(
    (d) => d.device_id !== estado.device_id && d.status === "ativo",
  );
  const paresOnline = outrosAtivos.filter((d) => d.online);

  const pausada = estado.estado === "pausada";
  const atencao = estado.sinal_atencao;
  const semParesOnline = !pausada && outrosAtivos.length > 0 && paresOnline.length === 0;

  let textoBotao: string;
  let classeEstado: string;
  if (atencao) {
    textoBotao = pausada
      ? `⚠ Atenção · Rede pausada`
      : paresOnline.length > 0
        ? `⚠ Atenção · ${paresOnline.length} ${paresOnline.length === 1 ? "par" : "pares"}`
        : "⚠ Atenção · Rede";
    classeEstado = "atencao";
  } else if (pausada) {
    textoBotao = `⏸ Rede pausada · ${rotuloPendencias(estado.pendencias_sync)}`;
    classeEstado = "pausada";
  } else if (paresOnline.length > 0) {
    textoBotao = `✓ Rede · ${paresOnline.length} ${paresOnline.length === 1 ? "par" : "pares"}`;
    classeEstado = "ativa";
  } else if (semParesOnline) {
    textoBotao = "○ Offline";
    classeEstado = "offline";
  } else {
    textoBotao = "✓ Rede ativa";
    classeEstado = "ativa";
  }

  const alternarPausa = async () => {
    setAlternando(true);
    try {
      if (pausada) {
        await api.redeRetomar();
        avisar("Rede Pessoal retomada.");
      } else {
        await api.redePausar();
        avisar("Rede Pessoal pausada (Modo offline).");
      }
      carregar();
    } catch (e) {
      falhou(e);
    } finally {
      setAlternando(false);
    }
  };

  const abrirConfigRede = () => {
    pop.fechar();
    window.dispatchEvent(new CustomEvent("atelier:config", { detail: "rede" }));
  };

  const handle = estado.nick ? `@${estado.nick}${estado.tag ? `#${estado.tag}` : ""}` : "Rede Pessoal";

  return (
    <>
      <button
        type="button"
        className={`bs-medida bs-rede ${classeEstado}`}
        onClick={pop.abrir}
        title={
          atencao
            ? `Atenção na Rede Pessoal (${handle}): ${estado.motivo_atencao ?? "verifique as configurações de rede"}`
            : `Rede Pessoal (${handle}): ${textoBotao}. Clique para ver pares ou pausar a rede.`
        }
      >
        <span>{textoBotao}</span>
      </button>

      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={310}>
          <div className="bs-rede-cab">
            <div className="menu-rotulo" style={{ padding: 0 }}>
              Rede Pessoal · {handle}
            </div>
            <span className={`selo ${atencao ? "cor-red" : pausada ? "cor-yellow" : "cor-green"}`}>
              {atencao ? "atenção" : pausada ? "pausada" : "ativa"}
            </span>
          </div>

          {atencao && (
            <div className="bs-rede-atencao" role="alert">
              <AlertTriangle size={14} />
              <span>{estado.motivo_atencao ?? "Condição de segurança detectada. Verifique Configurações → Rede."}</span>
            </div>
          )}

          <div className="bs-grupo">
            {outrosAtivos.length > 0 ? (
              outrosAtivos.map((d) => {
                const rota = rotuloRota(d.rota);
                return (
                  <div key={d.device_id} className="bs-rede-par">
                    <span className={`rede-ponto${d.online ? " online" : ""}`} />
                    <span className="bs-rede-par-nome" title={d.nome}>
                      {d.nome}
                    </span>
                    <span className={`selo ${d.online ? (rota === "Tailscale" ? "cor-purple" : "cor-blue") : "cor-gray"}`}>
                      {d.online ? (rota || "online") : "offline"}
                    </span>
                  </div>
                );
              })
            ) : (
              <div className="bs-linha">
                <span className="vazio">Nenhum outro aparelho pareado ainda.</span>
              </div>
            )}
          </div>

          {(estado.pendencias_sync > 0 || estado.conflitos_bancada.length > 0) && (
            <div className="bs-grupo">
              {estado.pendencias_sync > 0 && (
                <div className="bs-linha">
                  <span>Pendências locais</span>
                  <span>{estado.pendencias_sync}</span>
                </div>
              )}
              {estado.conflitos_bancada.length > 0 && (
                <div className="bs-linha forte">
                  <span>Conflitos de bancada</span>
                  <span className="selo cor-yellow">{estado.conflitos_bancada.length}</span>
                </div>
              )}
            </div>
          )}

          <div className="bs-rede-acoes">
            <button
              type="button"
              className="menu-item"
              disabled={alternando}
              onClick={alternarPausa}
            >
              {pausada ? (
                <>
                  <Play size={14} /> Retomar rede
                </>
              ) : (
                <>
                  <Pause size={14} /> Pausar rede (Modo offline)
                </>
              )}
            </button>
            <button type="button" className="menu-item" onClick={abrirConfigRede}>
              <Settings size={14} /> Configurações → Rede
            </button>
          </div>
        </Popover>
      )}
    </>
  );
}
