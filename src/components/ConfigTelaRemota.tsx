import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, BellRing, KeyRound, Monitor, Plus, RefreshCw, ShieldAlert, Smartphone, Trash2 } from "lucide-react";
import {
  api,
  type CompanionTelaUi,
  type ConfigTelaRemota as ConfigTelaRemotaPayload,
  type DispositivoRedeUi,
  type EstadoPortalTelaUi,
  type EventoRedeTela,
} from "../api";
import {
  obterConfigDetectorTela,
  salvarConfigDetectorTela,
  type ConfigDetectorTela,
  type RegraDetectorTela,
} from "../telaAtencao";
import { avisar, falhou } from "../ui";
import { Interruptor } from "./Automacao";
import "./portalTela.css";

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

  const [detector, setDetector] = useState<ConfigDetectorTela | null>(null);
  const [detectorIndisponivel, setDetectorIndisponivel] = useState(false);
  const [carregandoDetector, setCarregandoDetector] = useState(false);
  const [erroDetector, setErroDetector] = useState<string | null>(null);
  const [salvandoDetector, setSalvandoDetector] = useState(false);
  const [silencioTexto, setSilencioTexto] = useState("25");
  const [novaRegraNome, setNovaRegraNome] = useState("");
  const [novaRegraApp, setNovaRegraApp] = useState("");
  const [novaRegraExec, setNovaRegraExec] = useState("");
  const [novaRegraTitulo, setNovaRegraTitulo] = useState("");
  const [novaRegraSoTurno, setNovaRegraSoTurno] = useState(true);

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

  const companionsBackend = estado?.companions;
  const companionPorId = new Map<string, CompanionTelaUi>(
    (companionsBackend ?? []).map((c) => [c.device_id, c]),
  );
  const companionsAtivos: CompanionTelaUi[] =
    companionsBackend && companionsBackend.length > 0
      ? companionsBackend
      : dispositivos
          .filter((d) => d.papel === "companion" && d.status === "ativo")
          .map((d) => {
            const info = companionPorId.get(d.device_id);
            return {
              device_id: d.device_id,
              nome: d.nome,
              chave_p256_fingerprint: info?.chave_p256_fingerprint ?? null,
              erro_chave: info?.erro_chave ?? null,
            };
          });
  const temCompanionSemChave =
    companionsBackend !== undefined &&
    companionsAtivos.some((c) => !c.chave_p256_fingerprint && !c.erro_chave);
  const temCompanionErroChave = companionsAtivos.some((c) => Boolean(c.erro_chave));

  const habilitada = estado?.habilitada ?? false;
  const permitirControle = estado?.permitir_controle ?? false;
  const companionsPermitidos = estado?.companions_permitidos ?? [];
  const bloqueadoPorKillSwitch = Boolean(controleRemotoBloqueado || estado?.controle_remoto_bloqueado);
  const avisoSeg = estado?.aviso ? mensagemAvisoSeguranca(estado.aviso) : null;

  const carregarDetector = useCallback(async () => {
    setCarregandoDetector(true);
    setErroDetector(null);
    try {
      const cfg = await obterConfigDetectorTela();
      if (cfg === null) {
        setDetector(null);
        setDetectorIndisponivel(true);
      } else {
        setDetectorIndisponivel(false);
        setDetector(cfg);
        setSilencioTexto(String(cfg.silencio_agente_segs));
      }
    } catch (e) {
      setErroDetector(e instanceof Error ? e.message : String(e));
    } finally {
      setCarregandoDetector(false);
    }
  }, []);

  useEffect(() => {
    if (!habilitada) return;
    carregarDetector();
  }, [habilitada, carregarDetector]);

  const salvarDetector = async (proximo: ConfigDetectorTela, mensagemOk?: string) => {
    setSalvandoDetector(true);
    try {
      const atualizado = await salvarConfigDetectorTela(proximo);
      setDetector(atualizado);
      setSilencioTexto(String(atualizado.silencio_agente_segs));
      if (mensagemOk) avisar(mensagemOk);
    } catch (e) {
      falhou(e);
    } finally {
      setSalvandoDetector(false);
    }
  };

  const confirmarSilencio = () => {
    if (!detector || salvandoDetector) return;
    const bruto = Number.parseInt(silencioTexto, 10);
    const clamped = Number.isFinite(bruto) ? Math.max(5, Math.min(120, bruto)) : detector.silencio_agente_segs;
    setSilencioTexto(String(clamped));
    if (clamped !== detector.silencio_agente_segs) {
      salvarDetector({ ...detector, silencio_agente_segs: clamped });
    }
  };

  const adicionarRegraDetector = () => {
    if (!detector || salvandoDetector) return;
    const nome = novaRegraNome.trim();
    const app = novaRegraApp.trim();
    const exec = novaRegraExec.trim();
    const titulo = novaRegraTitulo.trim();
    if (!nome || (!app && !exec && !titulo)) return;
    const nova: RegraDetectorTela = {
      nome,
      so_durante_turno_ativo: novaRegraSoTurno,
      ...(app ? { app_contem: app } : {}),
      ...(exec ? { executavel_contem: exec } : {}),
      ...(titulo ? { titulo_contem: titulo } : {}),
    };
    salvarDetector(
      { ...detector, regras: [...detector.regras, nova] },
      `Regra "${nome}" adicionada.`,
    );
    setNovaRegraNome("");
    setNovaRegraApp("");
    setNovaRegraExec("");
    setNovaRegraTitulo("");
    setNovaRegraSoTurno(true);
  };

  const removerRegraDetector = (indice: number) => {
    if (!detector || salvandoDetector) return;
    const prox = detector.regras.filter((_, i) => i !== indice);
    salvarDetector({ ...detector, regras: prox });
  };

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
              <div className="rede-workspaces-lista" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}>
                {companionsAtivos.map((c) => {
                  const marcado = companionsPermitidos.includes(c.device_id);
                  const semChave = companionsBackend !== undefined && !c.chave_p256_fingerprint && !c.erro_chave;
                  return (
                    <div key={c.device_id} className="pt-companion-linha">
                      <label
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

                      {c.erro_chave ? (
                        <span
                          className="pt-chave-selo erro"
                          title={`Erro ao ler chave P-256 fixada: ${c.erro_chave}`}
                        >
                          <AlertTriangle size={12} /> Erro na chave P-256 · somente ver
                        </span>
                      ) : c.chave_p256_fingerprint ? (
                        <span
                          className="pt-chave-selo ok"
                          title="Fingerprint curto (SHA-256) da chave biométrica P-256 fixada neste PC"
                        >
                          <KeyRound size={12} />
                          <code>{c.chave_p256_fingerprint}</code>
                        </span>
                      ) : semChave ? (
                        <span
                          className="pt-chave-selo aviso"
                          title="Este Companion ainda não tem chave P-256 fixada neste PC e só poderá usar Somente ver"
                        >
                          <AlertTriangle size={12} /> Sem chave P-256 fixada · somente ver
                        </span>
                      ) : null}
                    </div>
                  );
                })}
              </div>
            ) : (
              <p className="dica" style={{ margin: 0 }}>
                Nenhum Companion pareado neste Warp.
              </p>
            )}

            {temCompanionErroChave && (
              <div className="rede-alerta erro" role="alert">
                <ShieldAlert size={15} />
                <div className="rede-alerta-corpo">
                  <p>
                    Não foi possível validar a chave P-256 fixada de um ou mais Companions. Por segurança, eles ficam
                    restritos a <strong>Somente ver</strong> até o arquivo de chaves ser corrigido.
                  </p>
                </div>
              </div>
            )}

            {temCompanionSemChave && (
              <div className="rede-alerta aviso" role="status">
                <AlertTriangle size={15} />
                <div className="rede-alerta-corpo">
                  <p>
                    Companions sem chave P-256 fixada neste PC ficam restritos a <strong>Somente ver</strong> — a
                    elevação para <strong>Controlar</strong> só é liberada após o celular fixar a chave biométrica.
                  </p>
                </div>
              </div>
            )}

            <p className="dica" style={{ margin: 0 }}>
              Elevar uma sessão para <strong>Controlar</strong> a partir do celular exige confirmação biométrica no
              aparelho.
            </p>
          </div>

          {habilitada && !detectorIndisponivel && (
            <div className="cfg-det-secao">
              <div className="cfg-det-cabeca">
                <BellRing size={14} />
                <span>Alertas de janela e espera</span>
                {carregandoDetector && !detector && <span className="selo cor-gray">carregando…</span>}
              </div>

              <p className="dica" style={{ margin: 0 }}>
                Avisa seus outros PCs da Rede Pessoal quando uma janela deste computador pedir atenção ou quando um
                agente ficar em silêncio esperando interação.
              </p>

              {erroDetector && !detector && (
                <div className="rede-alerta aviso" role="alert">
                  <AlertTriangle size={15} />
                  <div className="rede-alerta-corpo">
                    <p>Não foi possível carregar o detector local: {erroDetector}</p>
                    <div>
                      <button type="button" className="btn" onClick={carregarDetector}>
                        <RefreshCw size={13} /> Tentar novamente
                      </button>
                    </div>
                  </div>
                </div>
              )}

              {detector && (
                <div className="cfg-det-corpo">
                  <div className="auto-cabeca" style={{ marginBottom: 0 }}>
                    <span style={{ flex: 1, fontSize: 13, fontWeight: 500 }}>
                      Ativar alertas de janela e espera para outros PCs da Rede Pessoal
                    </span>
                    <Interruptor
                      ligado={detector.habilitado}
                      aoMudar={(v) =>
                        !salvandoDetector &&
                        salvarDetector(
                          { ...detector, habilitado: v },
                          v ? "Alertas de janela e espera ativados." : "Alertas de janela e espera desligados.",
                        )
                      }
                    />
                  </div>

                  <div className={`cfg-det-opcoes${detector.habilitado ? "" : " inativo"}`}>
                    <div className="cfg-det-campo-linha">
                      <div className="cfg-det-campo-info">
                        <label htmlFor="cfg-det-silencio" className="cfg-det-rotulo">
                          Tempo de silêncio do agente
                        </label>
                        <span className="dica" style={{ margin: 0 }}>
                          Intervalo sem saída antes de sinalizar espera na tela (5 a 120 s).
                        </span>
                      </div>
                      <div className="cfg-det-num-wrap">
                        <input
                          id="cfg-det-silencio"
                          type="number"
                          min={5}
                          max={120}
                          step={1}
                          className="cfg-det-input cfg-det-num"
                          disabled={!detector.habilitado || salvandoDetector}
                          value={silencioTexto}
                          onChange={(e) => setSilencioTexto(e.target.value)}
                          onBlur={confirmarSilencio}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") confirmarSilencio();
                          }}
                        />
                        <span className="cfg-det-unidade">s</span>
                      </div>
                    </div>

                    <div className="auto-cabeca" style={{ marginBottom: 0 }}>
                      <span style={{ flex: 1, fontSize: 13 }}>
                        Detectar janelas urgentes do sistema (Niri, Sway, Hyprland, X11, Windows)
                      </span>
                      <Interruptor
                        ligado={detector.habilitado && detector.detectar_urgencia_so}
                        aoMudar={(v) => {
                          if (!detector.habilitado || salvandoDetector) return;
                          salvarDetector({ ...detector, detectar_urgencia_so: v });
                        }}
                      />
                    </div>

                    <div className="cfg-det-privacidade">
                      <div className="auto-cabeca" style={{ marginBottom: 0 }}>
                        <span style={{ flex: 1, fontSize: 13 }}>
                          Incluir título da janela no alerta
                        </span>
                        <Interruptor
                          ligado={detector.habilitado && detector.incluir_titulo_janela}
                          aoMudar={(v) => {
                            if (!detector.habilitado || salvandoDetector) return;
                            salvarDetector({ ...detector, incluir_titulo_janela: v });
                          }}
                        />
                      </div>
                      <p className="dica" style={{ margin: 0 }}>
                        Desligado por padrão por privacidade: se ativar, o título da janela ativa poderá aparecer no
                        resumo do alerta enviado aos seus outros PCs.
                      </p>
                    </div>

                    <div className="cfg-det-regras">
                      <div className="cfg-det-regras-titulo">Regras locais de janela</div>
                      {detector.regras.length > 0 ? (
                        <div className="cfg-det-regras-lista">
                          {detector.regras.map((regra, idx) => (
                            <div key={`${regra.nome}-${idx}`} className="cfg-det-regra-item">
                              <div className="cfg-det-regra-info">
                                <strong>{regra.nome}</strong>
                                <div className="cfg-det-regra-tags">
                                  {regra.app_contem && (
                                    <span className="cfg-det-tag">
                                      app: <code>{regra.app_contem}</code>
                                    </span>
                                  )}
                                  {regra.executavel_contem && (
                                    <span className="cfg-det-tag">
                                      exec: <code>{regra.executavel_contem}</code>
                                    </span>
                                  )}
                                  {regra.titulo_contem && (
                                    <span className="cfg-det-tag">
                                      título: <code>{regra.titulo_contem}</code>
                                    </span>
                                  )}
                                  {regra.so_durante_turno_ativo && (
                                    <span className="cfg-det-tag turno">Só durante turno ativo</span>
                                  )}
                                </div>
                              </div>
                              <button
                                type="button"
                                className="btn"
                                disabled={!detector.habilitado || salvandoDetector}
                                onClick={() => removerRegraDetector(idx)}
                                title={`Remover regra "${regra.nome}"`}
                                aria-label={`Remover regra ${regra.nome}`}
                              >
                                <Trash2 size={13} />
                              </button>
                            </div>
                          ))}
                        </div>
                      ) : (
                        <p className="dica" style={{ margin: 0 }}>
                          Nenhuma regra local cadastrada.
                        </p>
                      )}

                      <div className="cfg-det-regra-form">
                        <div className="cfg-det-regra-grade">
                          <input
                            type="text"
                            className="cfg-det-input"
                            placeholder="Nome da regra (ex.: Aprovação SSH)"
                            disabled={!detector.habilitado || salvandoDetector}
                            value={novaRegraNome}
                            onChange={(e) => setNovaRegraNome(e.target.value)}
                          />
                          <input
                            type="text"
                            className="cfg-det-input"
                            placeholder="App contém (opcional)"
                            disabled={!detector.habilitado || salvandoDetector}
                            value={novaRegraApp}
                            onChange={(e) => setNovaRegraApp(e.target.value)}
                          />
                          <input
                            type="text"
                            className="cfg-det-input"
                            placeholder="Executável contém (opcional)"
                            disabled={!detector.habilitado || salvandoDetector}
                            value={novaRegraExec}
                            onChange={(e) => setNovaRegraExec(e.target.value)}
                          />
                          <input
                            type="text"
                            className="cfg-det-input"
                            placeholder="Título contém (opcional)"
                            disabled={!detector.habilitado || salvandoDetector}
                            value={novaRegraTitulo}
                            onChange={(e) => setNovaRegraTitulo(e.target.value)}
                          />
                        </div>
                        <div className="cfg-det-regra-rodape">
                          <label className="cfg-check-linha" style={{ fontSize: 12.5 }}>
                            <input
                              type="checkbox"
                              checked={novaRegraSoTurno}
                              disabled={!detector.habilitado || salvandoDetector}
                              onChange={(e) => setNovaRegraSoTurno(e.target.checked)}
                            />
                            Só durante turno ativo de agente
                          </label>
                          <button
                            type="button"
                            className="btn"
                            disabled={
                              !detector.habilitado ||
                              salvandoDetector ||
                              !novaRegraNome.trim() ||
                              (!novaRegraApp.trim() && !novaRegraExec.trim() && !novaRegraTitulo.trim())
                            }
                            onClick={adicionarRegraDetector}
                          >
                            <Plus size={13} /> Adicionar regra
                          </button>
                        </div>
                      </div>
                    </div>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
