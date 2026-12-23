import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, Monitor, RefreshCw, ShieldAlert, Smartphone } from "lucide-react";
import {
  api,
  type ConfigTelaRemota as ConfigTelaRemotaPayload,
  type DispositivoRedeUi,
  type EstadoPortalTelaUi,
  type EventoRedeTela,
} from "../api";
import { avisar, falhou } from "../ui";
import { Interruptor } from "./Automacao";

export interface ConfigTelaRemotaProps {
  dispositivos: DispositivoRedeUi[];
  controleRemotoBloqueado?: boolean;
}

function mensagemAvisoSeguranca(aviso: string): { titulo: string; corpo: string } {
  if (aviso === "selo_invalido") {
    return {
      titulo: "Tela remota desligada por segurança (selo inválido)",
      corpo:
        "O selo de integridade da configuração local não confere — o arquivo pode ter sido alterado fora do Atelier. O acesso remoto à tela foi desligado automaticamente até você salvar a configuração novamente.",
    };
  }
  if (aviso === "chaveiro_indisponivel") {
    return {
      titulo: "Chaveiro do sistema indisponível",
      corpo:
        "Não foi possível conferir o selo de integridade no chaveiro do sistema. Por segurança, o acesso remoto à tela permanece desligado.",
    };
  }
  return {
    titulo: "Configuração local de tela remota inválida",
    corpo: `A configuração local foi recusada por segurança (${aviso}) e permanece desligada até você salvar novamente.`,
  };
}

/**
 * Bloco isolado de opt-in local do Portal Remoto de Tela (#150) em Configurações → Warp.
 * A configuração mora localmente neste PC (selada com HMAC no chaveiro) e nunca sincroniza.
 */
export function ConfigTelaRemota({ dispositivos, controleRemotoBloqueado }: ConfigTelaRemotaProps) {
  const [estado, setEstado] = useState<EstadoPortalTelaUi | null>(null);
  const [carregando, setCarregando] = useState(true);
  const [erro, setErro] = useState<string | null>(null);
  const [salvando, setSalvando] = useState(false);

  const carregar = useCallback(async () => {
    setCarregando(true);
    setErro(null);
    try {
      const cfg = await api.redeTelaConfig();
      setEstado(cfg);
    } catch (e) {
      setErro(e instanceof Error ? e.message : String(e));
    } finally {
      setCarregando(false);
    }
  }, []);

  useEffect(() => {
    carregar();
    const aoEvento = (e: Event) => {
      const d = (e as CustomEvent<EventoRedeTela>).detail;
      if (d?.evento === "tela_config_mudou") {
        carregar();
      }
    };
    window.addEventListener("atelier:rede", aoEvento);
    return () => window.removeEventListener("atelier:rede", aoEvento);
  }, [carregar]);

  const salvar = async (proximo: ConfigTelaRemotaPayload, mensagemOk?: string) => {
    setSalvando(true);
    try {
      const atualizado = await api.redeTelaSalvarConfig(proximo);
      setEstado(atualizado);
      if (mensagemOk) avisar(mensagemOk);
    } catch (e) {
      falhou(e);
    } finally {
      setSalvando(false);
    }
  };

  const companionsAtivos = dispositivos.filter((d) => d.papel === "companion" && d.status === "ativo");

  const habilitada = estado?.habilitada ?? false;
  const permitirControle = estado?.permitir_controle ?? false;
  const companionsPermitidos = estado?.companions_permitidos ?? [];
  const bloqueadoPorKillSwitch = Boolean(controleRemotoBloqueado || estado?.controle_remoto_bloqueado);
  const avisoSeg = estado?.aviso ? mensagemAvisoSeguranca(estado.aviso) : null;

  const alternarHabilitada = (v: boolean) => {
    if (!estado || salvando) return;
    salvar(
      {
        habilitada: v,
        permitir_controle: v ? estado.permitir_controle : false,
        companions_permitidos: estado.companions_permitidos,
      },
      v ? "Acesso remoto à tela deste PC ativado." : "Acesso remoto à tela deste PC desligado.",
    );
  };

  const alternarControle = (v: boolean) => {
    if (!estado || salvando || !estado.habilitada) return;
    salvar(
      {
        habilitada: estado.habilitada,
        permitir_controle: v,
        companions_permitidos: estado.companions_permitidos,
      },
      v ? "Controle de mouse e teclado permitido." : "Controle de mouse e teclado desligado (somente ver).",
    );
  };

  const alternarCompanion = (deviceId: string, marcado: boolean) => {
    if (!estado || salvando) return;
    const prox = marcado
      ? [...new Set([...estado.companions_permitidos, deviceId])]
      : estado.companions_permitidos.filter((id) => id !== deviceId);
    salvar({
      habilitada: estado.habilitada,
      permitir_controle: estado.permitir_controle,
      companions_permitidos: prox,
    });
  };

  const resselarDesligado = () => {
    if (salvando) return;
    salvar(
      { habilitada: false, permitir_controle: false, companions_permitidos: [] },
      "Configuração local selada novamente (desligada).",
    );
  };

  return (
    <div className="auto-bloco">
      <div className="auto-cabeca">
        <Monitor size={16} />
        <strong>Tela remota (este PC)</strong>
        {carregando && !estado && <span className="selo cor-gray">carregando…</span>}
      </div>

      <p className="dica" style={{ marginTop: 0 }}>
        Configuração local deste computador (nunca sincroniza pela rede). Toda sessão nasce em{" "}
        <strong>Somente ver</strong> e exibe uma pílula no topo da tela com botão para desconectar.
      </p>

      {erro && !estado && (
        <div className="rede-alerta aviso" role="alert">
          <AlertTriangle size={16} />
          <div className="rede-alerta-corpo">
            <p>Não foi possível carregar a configuração de tela remota: {erro}</p>
            <div>
              <button type="button" className="btn" onClick={carregar}>
                <RefreshCw size={13} /> Tentar novamente
              </button>
            </div>
          </div>
        </div>
      )}

      {avisoSeg && (
        <div className="rede-alerta erro" role="alert">
          <ShieldAlert size={16} />
          <div className="rede-alerta-corpo">
            <strong>{avisoSeg.titulo}</strong>
            <p>{avisoSeg.corpo}</p>
            {estado?.aviso !== "chaveiro_indisponivel" && (
              <div>
                <button type="button" className="btn" disabled={salvando} onClick={resselarDesligado}>
                  {salvando ? "Salvando…" : "Confirmar e re-selar (manter desligado)"}
                </button>
              </div>
            )}
          </div>
        </div>
      )}

      {bloqueadoPorKillSwitch && (
        <div className="rede-alerta aviso" role="status">
          <AlertTriangle size={16} />
          <div className="rede-alerta-corpo">
            <p>
              O interruptor de emergência <strong>Bloquear controle remoto</strong> está ligado — enquanto permanecer
              ativo, nenhuma sessão de tela remota será aceita neste PC.
            </p>
          </div>
        </div>
      )}

      {estado && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="auto-cabeca" style={{ marginBottom: 0 }}>
            <span style={{ flex: 1, fontSize: 13.5, fontWeight: 500 }}>
              Permitir acesso remoto à tela deste PC
            </span>
            <Interruptor ligado={habilitada} aoMudar={(v) => !salvando && alternarHabilitada(v)} />
          </div>

          <div
            className="auto-cabeca"
            style={{ marginBottom: 0, opacity: habilitada ? 1 : 0.55 }}
            title={habilitada ? undefined : "Ative primeiro o acesso remoto à tela deste PC"}
          >
            <span style={{ flex: 1, fontSize: 13.5, fontWeight: 500 }}>
              Permitir controle de mouse e teclado
            </span>
            <Interruptor
              ligado={habilitada && permitirControle}
              aoMudar={(v) => {
                if (!habilitada || salvando) return;
                alternarControle(v);
              }}
            />
          </div>

          <div
            style={{
              paddingTop: 8,
              borderTop: "1px solid var(--borda)",
              display: "flex",
              flexDirection: "column",
              gap: 8,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 13, fontWeight: 600 }}>
              <Smartphone size={14} />
              <span>Companions autorizados a ver esta tela</span>
            </div>

            {companionsAtivos.length > 0 ? (
              <div className="rede-workspaces-lista">
                {companionsAtivos.map((c) => {
                  const marcado = companionsPermitidos.includes(c.device_id);
                  return (
                    <label
                      key={c.device_id}
                      className={`rede-workspace-chip${marcado ? " marcada" : ""}`}
                      style={!habilitada ? { opacity: 0.6 } : undefined}
                      title={c.device_id}
                    >
                      <input
                        type="checkbox"
                        checked={marcado}
                        disabled={!habilitada || salvando}
                        onChange={(e) => alternarCompanion(c.device_id, e.target.checked)}
                      />
                      {c.nome}
                    </label>
                  );
                })}
              </div>
            ) : (
              <p className="dica" style={{ margin: 0 }}>
                Nenhum Companion pareado neste Warp.
              </p>
            )}

            <p className="dica" style={{ margin: 0 }}>
              Elevar uma sessão para <strong>Controlar</strong> a partir do celular exige confirmação biométrica no
              aparelho.
            </p>
          </div>
        </div>
      )}
    </div>
  );
}
