import { Fragment, useCallback, useEffect, useState } from "react";
import { AlertTriangle, BellRing, ExternalLink, Monitor, Pause, Play, Send, Settings } from "lucide-react";
import {
  api,
  formatarBytes,
  formatarTaxa,
  type ConflitoTexto,
  type DispositivoRedeUi,
  type EstadoRedeUi,
  type EventoRedeTela,
  type HandoffTelaInfo,
  type TransferenciaAtivaUi,
} from "../api";
import {
  assinarEstadoRede,
  obterEstadoRede,
  obterSnapshotEstadoRede,
} from "../redeEstadoCompartilhado";
import { abrir, avisar, falhou, mostrar } from "../ui";
import { alertaAtivoParaPeer, assinarAlertasTela, dispensarAlertaPeer } from "../telaAtencao";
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

/** Falha real de conexão que merece atenção (e não só "o outro PC está desligado"). */
function falhaComAtencao(d: DispositivoRedeUi): boolean {
  return !d.online && d.ultimo_erro?.gravidade === "atencao";
}

function rotuloPendencias(n: number): string {
  return `${n} ${n === 1 ? "pendência" : "pendências"}`;
}

function rotuloArquivos(n: number): string {
  return `${n} ${n === 1 ? "arquivo" : "arquivos"}`;
}

function nomeCurtoCaminho(caminhoRel: string): string {
  const partes = caminhoRel.split(/[\\/]/).filter(Boolean);
  return partes.pop() ?? caminhoRel;
}

/** Indicador discreto do Warp (rede pessoal) na barra de status. Oculto por completo quando o Warp está desligado ou indisponível. */
export function IndicadorRede({ handoffAlvo }: { handoffAlvo?: { item_id?: number; conversa_id?: number } } = {}) {
  const [estado, setEstado] = useState<EstadoRedeUi | null>(() => obterSnapshotEstadoRede().estado);
  const [conflitos, setConflitos] = useState<ConflitoTexto[] | null>(null);
  const [backupsConflito, setBackupsConflito] = useState<string[]>([]);
  const [alternando, setAlternando] = useState(false);
  const [enviandoHandoff, setEnviandoHandoff] = useState(false);
  const [, setVersaoAlertasTela] = useState(0);
  const pop = usePopover();

  const carregar = useCallback((forcar = false) => {
    obterEstadoRede({ forcar })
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
    return assinarAlertasTela(() => setVersaoAlertasTela((v) => v + 1));
  }, []);

  useEffect(() => {
    const desassinar = assinarEstadoRede(setEstado);
    carregar();
    const aoEvento = (ev: Event) => {
      const d = (ev as CustomEvent<EventoRedeTela>).detail;
      if (d?.evento === "arquivo_progresso" && d.arquivo_uuid) {
        const direcao: "down" | "up" = d.direcao === "up" ? "up" : "down";
        const pct = Math.max(0, Math.min(100, Math.round(d.progresso_pct ?? 0)));
        const baixados = d.bytes_baixados ?? 0;
        const tam = d.tamanho_bytes ?? 0;
        setEstado((prev) => {
          if (!prev) return prev;
          const lista = prev.transferencias_ativas ?? [];
          const idx = lista.findIndex(
            (t) =>
              t.arquivo_uuid === d.arquivo_uuid &&
              t.direcao === direcao &&
              (!d.bancada_id || t.bancada_id === d.bancada_id),
          );
          let prox: TransferenciaAtivaUi[];
          if (idx >= 0) {
            prox = lista.map((t, i) =>
              i === idx
                ? {
                    ...t,
                    bytes_baixados: baixados,
                    tamanho_bytes: tam || t.tamanho_bytes,
                    progresso_pct: pct,
                  }
                : t,
            );
          } else {
            prox = [
              ...lista,
              {
                bancada_id: d.bancada_id ?? "",
                bancada: "",
                arquivo_uuid: d.arquivo_uuid!,
                caminho_relativo: d.caminho_relativo ?? d.arquivo_uuid!,
                prioridade: "p0",
                bytes_baixados: baixados,
                tamanho_bytes: tam,
                progresso_pct: pct,
                direcao,
              },
            ];
          }
          return { ...prev, transferencias_ativas: prox };
        });
        return;
      }

      if (d?.evento === "conflito_salvo" && d.caminho_backup) {
        const bk = d.caminho_backup;
        setBackupsConflito((prev) => [bk, ...prev.filter((c) => c !== bk)].slice(0, 10));
      }
    };
    const aoFoco = () => {
      if (!document.hidden) carregar();
    };
    window.addEventListener("atelier:rede", aoEvento);
    window.addEventListener("focus", aoFoco);
    return () => {
      desassinar();
      window.removeEventListener("atelier:rede", aoEvento);
      window.removeEventListener("focus", aoFoco);
    };
  }, [carregar]);

  const conflitosTextoCount = estado?.conflitos_texto ?? 0;
  const conflitosArquivoCount = estado?.conflitos_arquivo ?? 0;

  useEffect(() => {
    if (!pop.ancora) return;
    carregar();
    if (conflitosTextoCount > 0) {
      carregarConflitos();
    } else {
      setConflitos([]);
    }
  }, [pop.ancora, conflitosTextoCount, carregar, carregarConflitos]);

  // 100% opt-in: zero poluição visual quando desligada ou sem feature `rede`
  if (!estado || estado.estado === "desligada") return null;

  const outrosAtivos = estado.dispositivos.filter(
    (d) => d.device_id !== estado.device_id && d.status === "ativo",
  );
  const paresOnline = outrosAtivos.filter((d) => d.online);
  const paresComFalha = outrosAtivos.filter(falhaComAtencao);
  const algumComAtencao = paresComFalha.length > 0;
  const falhasEntrada = estado.falhas_entrada_recentes ?? [];
  const temOutroParOnline = !estado.estado || estado.estado === "ativa"
    ? paresOnline.some((d) => d.papel === "par")
    : false;
  const handoffDisponivel: HandoffTelaInfo | null =
    estado.ultimo_handoff && estado.ultimo_handoff.device_id !== estado.device_id
      ? estado.ultimo_handoff
      : null;

  const pausada = estado.estado === "pausada";
  const motorParado = estado.estado === "ativa" && estado.runtime_ativo === false;
  const atencao = estado.sinal_atencao;
  const totalConflitos = conflitosTextoCount + conflitosArquivoCount;
  const temConflito = totalConflitos > 0;
  const emDia = estado.p1_em_dia;

  const p0Pendentes = estado.p0_pendentes ?? 0;
  const p2Pendentes = estado.p2_pendentes ?? 0;
  const bytesP0 = estado.bytes_pendentes_p0 ?? 0;
  const bytesP2 = estado.bytes_pendentes_p2 ?? 0;
  const taxaDown = estado.taxa_down_bps ?? 0;
  const taxaUp = estado.taxa_up_bps ?? 0;
  const transferencias = estado.transferencias_ativas ?? [];
  const temAtividadeCarga = taxaDown > 0 || taxaUp > 0 || p0Pendentes > 0 || p2Pendentes > 0 || transferencias.length > 0;

  // Prioridade visual (§7.5 + estilo Kazaa/Torrent na barra de status)
  let textoBotao: string;
  let classeEstado: string;
  if (atencao) {
    textoBotao = "⚠ Atenção";
    classeEstado = "atencao";
  } else if (motorParado) {
    textoBotao = "⚠ Warp iniciando…";
    classeEstado = "conflito";
  } else if (temConflito) {
    textoBotao = totalConflitos > 1 ? `⚠ Conflito salvo (${totalConflitos})` : "⚠ Conflito salvo";
    classeEstado = "conflito";
  } else if (pausada) {
    textoBotao =
      estado.pendencias_sync > 0
        ? `⏸ Warp pausado · ${rotuloPendencias(estado.pendencias_sync)}`
        : "⏸ Warp pausado";
    classeEstado = "pausada";
  } else if (taxaDown > 0 || p0Pendentes > 0) {
    const soP2 = emDia && p0Pendentes === 0 && p2Pendentes > 0;
    if (soP2) {
      textoBotao = `✓ P1 · ↓ ${taxaDown > 0 ? formatarTaxa(taxaDown) : formatarBytes(bytesP2)}`;
    } else if (taxaDown > 0) {
      textoBotao = `↓ ${formatarTaxa(taxaDown)}`;
    } else {
      textoBotao = `↓ ${bytesP0 > 0 ? formatarBytes(bytesP0) : `${p0Pendentes} P0`}`;
    }
    classeEstado = "sincronizando";
  } else if (emDia && p2Pendentes > 0) {
    textoBotao = `✓ P1 · ↓ ${bytesP2 > 0 ? formatarBytes(bytesP2) : rotuloArquivos(p2Pendentes)}`;
    classeEstado = "sincronizando";
  } else if (taxaUp > 0) {
    textoBotao = `↑ ${formatarTaxa(taxaUp)}`;
    classeEstado = "sincronizando";
  } else if (outrosAtivos.length === 0) {
    textoBotao = "✓ Warp ativo";
    classeEstado = "ativa";
  } else if (paresOnline.length > 0 && emDia) {
    textoBotao = "✓ Sincronizado";
    classeEstado = "ativa";
  } else if (paresOnline.length > 0 && !emDia) {
    textoBotao = "↻ Sincronizando…";
    classeEstado = "sincronizando";
  } else if (outrosAtivos.length > 0 && paresOnline.length === 0 && algumComAtencao) {
    // Há aparelhos pareados e nenhum conectou por um motivo real: nada de "0 pares" mudo.
    textoBotao = `⚠ Falha de conexão (${paresComFalha.length})`;
    classeEstado = "atencao";
  } else {
    textoBotao = "● Online · 0 pares";
    classeEstado = "ativa";
  }

  const seloCabecalho = atencao
    ? { classe: "cor-red", texto: "atenção" }
    : motorParado
      ? { classe: "cor-yellow", texto: "iniciando" }
      : temConflito
      ? { classe: "cor-yellow", texto: totalConflitos > 1 ? `${totalConflitos} conflitos` : "conflito" }
      : pausada
        ? { classe: "cor-yellow", texto: "pausado" }
        : taxaDown > 0 || p0Pendentes > 0 || p2Pendentes > 0
          ? { classe: "cor-blue", texto: "transferindo" }
          : taxaUp > 0
            ? { classe: "cor-blue", texto: "enviando" }
            : outrosAtivos.length === 0
              ? { classe: "cor-green", texto: "ativo" }
              : paresOnline.length > 0 && emDia
                ? { classe: "cor-green", texto: "sincronizado" }
                : paresOnline.length > 0
                  ? { classe: "cor-blue", texto: "sincronizando" }
                  : algumComAtencao
                    ? { classe: "cor-red", texto: "falha de conexão" }
                    : { classe: "cor-green", texto: "online · 0 pares" };

  const alternarPausa = async () => {
    setAlternando(true);
    try {
      if (pausada) {
        await api.redeRetomar();
        avisar("Warp retomado.");
      } else {
        await api.redePausar();
        avisar("Warp pausado (Modo offline).");
      }
      carregar(true);
    } catch (e) {
      falhou(e);
    } finally {
      setAlternando(false);
    }
  };

  const iniciarMotorAgora = async () => {
    setAlternando(true);
    try {
      await api.redeRetomar();
      avisar("Warp iniciado.");
    } catch (e) {
      falhou(e);
    } finally {
      carregar(true);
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

  const handle = estado.nick ? `@${estado.nick}${estado.tag ? `#${estado.tag}` : ""}` : "Warp";

  return (
    <>
      <button
        type="button"
        className={`bs-medida bs-rede ${classeEstado}`}
        onClick={pop.abrir}
        title={
          atencao
            ? `Atenção no Warp (${handle}): ${estado.motivo_atencao ?? "verifique as configurações do Warp"}`
            : temConflito
              ? `Warp (${handle}): ${totalConflitos} ${totalConflitos === 1 ? "conflito salvo" : "conflitos salvos"}. Clique para revisar.`
              : `Warp (${handle}): ${textoBotao}. Clique para ver transferências, filas, pares ou pausar o Warp.`
        }
      >
        <span>{textoBotao}</span>
      </button>

      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={348}>
          <div className="bs-rede-cab">
            <div className="menu-rotulo" style={{ padding: 0 }}>
              Warp · {handle}
            </div>
            <span className={`selo ${seloCabecalho.classe}`}>{seloCabecalho.texto}</span>
          </div>

          {atencao && (
            <div className="bs-rede-atencao" role="alert">
              <AlertTriangle size={14} />
              <span>{estado.motivo_atencao ?? "Condição de segurança detectada. Verifique Configurações → Warp."}</span>
            </div>
          )}

          {motorParado && (
            <div className="bs-rede-atencao" role="alert">
              <AlertTriangle size={14} />
              <span>
                {estado.erro_runtime ?? "Aguardando inicialização do Warp..."} O atelier continua tentando em segundo plano.
              </span>
              <button type="button" className="btn" disabled={alternando} onClick={iniciarMotorAgora}>
                Tentar iniciar agora
              </button>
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
                <span className="selo cor-yellow">{totalConflitos}</span>
              </div>
              {conflitosTextoCount > 0 && (
                conflitos === null ? (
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
                          em outros workspaces
                        </span>
                      </div>
                    )}
                  </>
                ) : (
                  <div className="bs-linha">
                    <span className="vazio">
                      Há {conflitosTextoCount}{" "}
                      {conflitosTextoCount === 1 ? "conflito salvo" : "conflitos salvos"} em outra(s) workspace(s)
                    </span>
                  </div>
                )
              )}
              {(conflitosArquivoCount > 0 || backupsConflito.length > 0) && (
                <div className="bs-rede-conflito-arquivo">
                  <span>
                    {conflitosArquivoCount <= 1
                      ? "1 conflito de arquivo preservado"
                      : `${conflitosArquivoCount} conflitos de arquivo preservados`}{" "}
                    em <code>.atelier-versoes/</code>
                  </span>
                  {backupsConflito.length > 0 && (
                    <div className="bs-rede-conflito-backups">
                      {backupsConflito.map((bk) => (
                        <div key={bk} className="bs-rede-conflito-backup-item" title={bk}>
                          <code>{bk}</code>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          {/* Transferências e Filas (P1, P0, P2, taxas e progresso por arquivo) */}
          <div className="bs-grupo bs-rede-carga">
            <div className="bs-rede-sec-cab">
              <span>Transferências e Filas</span>
              <span className="bs-rede-taxas">
                <span title="Velocidade de download">↓ {formatarTaxa(taxaDown)}</span>
                <span>·</span>
                <span title="Velocidade de upload">↑ {formatarTaxa(taxaUp)}</span>
              </span>
            </div>

            <div className="bs-rede-filas">
              <div className="bs-linha">
                <span>P1 (dados e notas)</span>
                <span className={emDia ? "bs-rede-ok" : "bs-rede-sync"}>
                  {emDia
                    ? "Em dia"
                    : estado.pendencias_sync > 0
                      ? rotuloPendencias(estado.pendencias_sync)
                      : "Sincronizando"}
                </span>
              </div>
              <div className="bs-linha">
                <span>Fila P0 (sob demanda)</span>
                <span>
                  {p0Pendentes > 0
                    ? `${rotuloArquivos(p0Pendentes)} · ${formatarBytes(bytesP0)}`
                    : "Vazia"}
                </span>
              </div>
              <div className="bs-linha">
                <span>Fila P2 (em segundo plano)</span>
                <span>
                  {p2Pendentes > 0
                    ? `${rotuloArquivos(p2Pendentes)} · ${formatarBytes(bytesP2)}`
                    : "Vazia"}
                </span>
              </div>
            </div>

            {transferencias.length > 0 ? (
              <div className="bs-rede-transfers">
                {transferencias.map((t) => {
                  const pct = Math.max(0, Math.min(100, Math.round(t.progresso_pct)));
                  const nome = nomeCurtoCaminho(t.caminho_relativo);
                  const seta = t.direcao === "up" ? "↑" : "↓";
                  const prio = t.prioridade === "p0" ? "P0" : "P2";
                  return (
                    <div
                      key={`${t.bancada_id}:${t.arquivo_uuid}:${t.direcao}`}
                      className="bs-rede-transfer"
                      title={`${t.bancada ? `[${t.bancada}] ` : ""}${t.caminho_relativo} — ${formatarBytes(t.bytes_baixados)} / ${formatarBytes(t.tamanho_bytes)}`}
                    >
                      <div className="bs-rede-transfer-topo">
                        <span className={`selo bs-rede-prio ${t.prioridade === "p0" ? "cor-blue" : "cor-gray"}`}>
                          {prio}
                        </span>
                        <span className="bs-rede-transfer-seta">{seta}</span>
                        <span className="bs-rede-transfer-nome">{nome}</span>
                        <span className="bs-rede-transfer-pct">{pct}%</span>
                      </div>
                      <div className="bs-rede-barra" aria-hidden="true">
                        <div
                          className={`bs-rede-barra-preench${t.direcao === "up" ? " up" : ""}`}
                          style={{ width: `${pct}%` }}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            ) : !temAtividadeCarga ? (
              <div className="bs-linha">
                <span className="vazio">Nenhuma transferência ativa.</span>
              </div>
            ) : null}
          </div>

          <div className="bs-grupo">
            {!pausada && !motorParado && (
              <div className="bs-rede-par">
                <span className="rede-ponto online" />
                <span className="bs-rede-par-nome" title={estado.device_nome ?? undefined}>
                  {estado.device_nome ? `Este PC (${estado.device_nome})` : "Este PC"}
                </span>
                <span className="selo cor-green">online</span>
              </div>
            )}
            {outrosAtivos.length > 0 ? (
              outrosAtivos.map((d) => {
                const rota = rotuloRota(d.rota);
                const podeVerTela = !pausada && !motorParado && d.papel === "par" && d.online;
                const alertaTela = alertaAtivoParaPeer(d.device_id);
                const comFalha = falhaComAtencao(d);
                const erroLeve = !d.online && !comFalha ? d.ultimo_erro : null;
                return (
                  <Fragment key={d.device_pub_hex}>
                  <div className="bs-rede-par">
                    <span className={`rede-ponto${d.online ? " online" : ""}`} />
                    <span className="bs-rede-par-nome" title={d.nome}>
                      {d.nome}
                    </span>
                    {podeVerTela && (
                      <button
                        type="button"
                        className="bs-rede-ver-tela"
                        style={
                          alertaTela
                            ? {
                                background: "var(--c-yellow)",
                                borderColor: "var(--b-yellow)",
                                color: "var(--t-yellow)",
                                fontWeight: 600,
                              }
                            : undefined
                        }
                        onClick={() => {
                          dispensarAlertaPeer(d.device_id);
                          pop.fechar();
                          abrir({ v: "tela", peer: d.device_id, nome: d.nome }, true, true);
                        }}
                        title={
                          alertaTela
                            ? `${d.nome} pede atenção na tela: ${alertaTela.resumo || "clique para abrir"}`
                            : `Abrir tela remota de ${d.nome} ao lado`
                        }
                      >
                        {alertaTela ? <BellRing size={11} /> : <Monitor size={11} />} Ver tela
                      </button>
                    )}
                    {comFalha ? (
                      <span className="selo cor-red" title={d.ultimo_erro?.texto}>
                        ⚠ atenção
                      </span>
                    ) : (
                      <span className={`selo ${d.online ? (rota === "Tailscale" ? "cor-purple" : "cor-blue") : "cor-gray"}`}>
                        {d.online ? (rota || "online") : "offline"}
                      </span>
                    )}
                  </div>
                  {comFalha && d.ultimo_erro && (
                    <div className="bs-linha rede-diag-linha atencao" title={`Última tentativa: ${dataHora(new Date(d.ultimo_erro.em * 1000).toISOString())}`}>
                      <span>{d.ultimo_erro.texto}</span>
                    </div>
                  )}
                  {erroLeve && (
                    <div className="bs-linha rede-diag-linha">
                      <span className="vazio">offline · {erroLeve.texto}</span>
                    </div>
                  )}
                  </Fragment>
                );
              })
            ) : (
              <div className="bs-linha">
                <span className="vazio">Nenhum outro aparelho pareado ainda.</span>
              </div>
            )}
          </div>

          {!pausada && !motorParado && outrosAtivos.length > 0 && paresOnline.length === 0 && (
            algumComAtencao ? (
              <div className="bs-grupo rede-diag-grupo">
                {paresComFalha.map((d) => (
                  <div key={d.device_pub_hex} className="bs-linha rede-diag-linha atencao">
                    <span>
                      Não consegui conectar a {d.nome}: {d.ultimo_erro?.texto}
                    </span>
                  </div>
                ))}
              </div>
            ) : (
              <div className="bs-linha">
                <span className="vazio">Você está online — nenhum outro dispositivo conectado agora.</span>
              </div>
            )
          )}

          {!pausada && !motorParado && falhasEntrada.length > 0 && (
            <div className="bs-grupo rede-diag-grupo">
              <div className="bs-rede-sec-cab">
                <span>Entradas recusadas</span>
                <span className="selo cor-yellow">{falhasEntrada.length}</span>
              </div>
              {falhasEntrada.map((f) => (
                <div key={f.origem} className="bs-linha rede-diag-linha" title={`Última: ${dataHora(new Date(f.em * 1000).toISOString())}`}>
                  <span>
                    <code>{f.origem}</code> · {f.texto}
                    {f.tentativas > 1 ? ` (×${f.tentativas})` : ""}
                  </span>
                </div>
              ))}
            </div>
          )}

          {estado.conflitos_bancada.length > 0 && (
            <div className="bs-grupo">
              <div className="bs-linha forte">
                <span>Conflitos de workspace</span>
                <span className="selo cor-yellow">{estado.conflitos_bancada.length}</span>
              </div>
            </div>
          )}

          <div className="bs-rede-acoes">
            {!pausada && !motorParado && temOutroParOnline && (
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
                  <Play size={14} /> Retomar Warp
                </>
              ) : (
                <>
                  <Pause size={14} /> Pausar Warp (Modo offline)
                </>
              )}
            </button>
            <button type="button" className="menu-item" onClick={abrirConfigRede}>
              <Settings size={14} /> Configurações → Warp
            </button>
          </div>
        </Popover>
      )}
    </>
  );
}
