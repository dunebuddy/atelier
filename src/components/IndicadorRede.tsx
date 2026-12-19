import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, ExternalLink, Pause, Play, Send, Settings } from "lucide-react";
import { api, type ConflitoTexto, type EstadoRedeUi, type HandoffTelaInfo } from "../api";
import { avisar, falhou, mostrar } from "../ui";
import { dataHora } from "../visao";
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
export function IndicadorRede({ handoffAlvo }: { handoffAlvo?: { item_id?: number; conversa_id?: number } } = {}) {
  const [estado, setEstado] = useState<EstadoRedeUi | null>(null);
  const [conflitos, setConflitos] = useState<ConflitoTexto[] | null>(null);
  const [alternando, setAlternando] = useState(false);
  const [enviandoHandoff, setEnviandoHandoff] = useState(false);
  const pop = usePopover();

  const carregar = useCallback(() => {
    api
      .redeEstado()
      .then((res) => setEstado(res))
      .catch(() => {
        // Silencioso na barra de status se o núcleo ainda estiver subindo ou offline
      });
  }, []);

  const carregarConflitos = useCallback(() => {
    api
      .conflitosTexto()
      .then((lista) => setConflitos(lista))
      .catch(() => setConflitos([]));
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

  const conflitosTextoCount = estado?.conflitos_texto ?? 0;

  useEffect(() => {
    if (!pop.ancora) return;
    if (conflitosTextoCount > 0) {
      carregarConflitos();
    } else {
      setConflitos([]);
    }
  }, [pop.ancora, conflitosTextoCount, carregarConflitos]);

  // 100% opt-in: zero poluição visual quando desligada ou sem feature `rede`
  if (!estado || estado.estado === "desligada") return null;

  const outrosAtivos = estado.dispositivos.filter(
    (d) => d.device_id !== estado.device_id && d.status === "ativo",
  );
  const paresOnline = outrosAtivos.filter((d) => d.online);
  const temOutroParOnline = !estado.estado || estado.estado === "ativa"
    ? paresOnline.some((d) => d.papel === "par")
    : false;
  const handoffDisponivel: HandoffTelaInfo | null =
    estado.ultimo_handoff && estado.ultimo_handoff.device_id !== estado.device_id
      ? estado.ultimo_handoff
      : null;

  const pausada = estado.estado === "pausada";
  const atencao = estado.sinal_atencao;
  const temConflito = conflitosTextoCount > 0;
  const emDia = estado.p1_em_dia;

  // Prioridade visual (§7.5)
  let textoBotao: string;
  let classeEstado: string;
  if (atencao) {
    textoBotao = "⚠ Atenção";
    classeEstado = "atencao";
  } else if (temConflito) {
    textoBotao = conflitosTextoCount > 1 ? `⚠ Conflito salvo (${conflitosTextoCount})` : "⚠ Conflito salvo";
    classeEstado = "conflito";
  } else if (pausada) {
    textoBotao =
      estado.pendencias_sync > 0
        ? `⏸ Rede pausada · ${rotuloPendencias(estado.pendencias_sync)}`
        : "⏸ Rede pausada";
    classeEstado = "pausada";
  } else if (outrosAtivos.length === 0) {
    textoBotao = "✓ Rede ativa";
    classeEstado = "ativa";
  } else if (paresOnline.length > 0 && emDia) {
    textoBotao = "✓ Sincronizado";
    classeEstado = "ativa";
  } else if (paresOnline.length > 0 && !emDia) {
    textoBotao = "↻ Sincronizando…";
    classeEstado = "sincronizando";
  } else {
    textoBotao = "○ Offline";
    classeEstado = "offline";
  }

  const seloCabecalho = atencao
    ? { classe: "cor-red", texto: "atenção" }
    : temConflito
      ? { classe: "cor-yellow", texto: conflitosTextoCount > 1 ? `${conflitosTextoCount} conflitos` : "conflito" }
      : pausada
        ? { classe: "cor-yellow", texto: "pausada" }
        : outrosAtivos.length === 0
          ? { classe: "cor-green", texto: "ativa" }
          : paresOnline.length > 0 && emDia
            ? { classe: "cor-green", texto: "sincronizado" }
            : paresOnline.length > 0
              ? { classe: "cor-blue", texto: "sincronizando" }
              : { classe: "cor-gray", texto: "offline" };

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

  const abrirDocumentoConflito = (itemId: number) => {
    pop.fechar();
    mostrar({ v: "item", id: itemId });
  };

  const abrirHandoff = (info: HandoffTelaInfo) => {
    pop.fechar();
    window.dispatchEvent(new CustomEvent("atelier:abrir-handoff", { detail: info }));
  };

  const enviarHandoffAtual = async () => {
    setEnviandoHandoff(true);
    try {
      await api.redeEnviarHandoff(handoffAlvo ?? {});
      avisar("Tela atual enviada para outro PC (Handoff).");
      pop.fechar();
    } catch (e) {
      falhou(e);
    } finally {
      setEnviandoHandoff(false);
    }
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
            : temConflito
              ? `Rede Pessoal (${handle}): ${conflitosTextoCount} ${conflitosTextoCount === 1 ? "conflito de edição salvo" : "conflitos de edição salvos"} em Versões. Clique para revisar.`
              : `Rede Pessoal (${handle}): ${textoBotao}. Clique para ver pares ou pausar a rede.`
        }
      >
        <span>{textoBotao}</span>
      </button>

      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={320}>
          <div className="bs-rede-cab">
            <div className="menu-rotulo" style={{ padding: 0 }}>
              Rede Pessoal · {handle}
            </div>
            <span className={`selo ${seloCabecalho.classe}`}>{seloCabecalho.texto}</span>
          </div>

          {atencao && (
            <div className="bs-rede-atencao" role="alert">
              <AlertTriangle size={14} />
              <span>{estado.motivo_atencao ?? "Condição de segurança detectada. Verifique Configurações → Rede."}</span>
            </div>
          )}

          {handoffDisponivel && (
            <div className="bs-rede-handoff">
              <div className="bs-rede-handoff-info">
                <strong>Continuar de {handoffDisponivel.device_nome}</strong>
                <span>{dataHora(handoffDisponivel.atualizado_em)}</span>
              </div>
              <button
                type="button"
                className="btn primario"
                onClick={() => abrirHandoff(handoffDisponivel)}
              >
                <ExternalLink size={12} /> Abrir aqui
              </button>
            </div>
          )}

          {temConflito && (
            <div className="bs-rede-conflitos">
              <div className="bs-rede-conflitos-titulo">
                <span>⚠ Conflitos salvos</span>
                <span className="selo cor-yellow">{conflitosTextoCount}</span>
              </div>
              {conflitos === null ? (
                <div className="bs-linha">
                  <span className="vazio">Carregando conflitos…</span>
                </div>
              ) : conflitos.length > 0 ? (
                <>
                  {conflitos.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      className="bs-rede-conflito-item"
                      onClick={() => abrirDocumentoConflito(c.item_id)}
                      title={`Abrir #${c.item_codigo} ${c.item_titulo || "Sem título"} para revisar o conflito`}
                    >
                      <span className="bs-rede-conflito-topo">
                        <span className="id-item">#{c.item_codigo}</span>
                        <span className="bs-rede-conflito-titulo">{c.item_titulo || "Sem título"}</span>
                      </span>
                      <span className="bs-rede-conflito-meta">
                        <span>{c.alvo === "nota" ? "Nota" : "Texto"}</span>
                        <span>·</span>
                        <span>{dataHora(c.criado_em)}</span>
                        {c.conflito_origem && (
                          <>
                            <span>·</span>
                            <span>{c.conflito_origem}</span>
                          </>
                        )}
                      </span>
                    </button>
                  ))}
                  {conflitosTextoCount > conflitos.length && (
                    <div className="bs-linha">
                      <span className="vazio">
                        E mais {conflitosTextoCount - conflitos.length}{" "}
                        {conflitosTextoCount - conflitos.length === 1
                          ? "conflito salvo"
                          : "conflitos salvos"}{" "}
                        em outra(s) bancada(s)
                      </span>
                    </div>
                  )}
                </>
              ) : (
                <div className="bs-linha">
                  <span className="vazio">
                    Há {conflitosTextoCount}{" "}
                    {conflitosTextoCount === 1 ? "conflito salvo" : "conflitos salvos"} em outra(s) bancada(s)
                  </span>
                </div>
              )}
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
            {!pausada && temOutroParOnline && (
              <button
                type="button"
                className="menu-item"
                disabled={enviandoHandoff}
                onClick={enviarHandoffAtual}
              >
                <Send size={14} /> {enviandoHandoff ? "Enviando tela…" : "Enviar tela atual (Handoff)"}
              </button>
            )}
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
