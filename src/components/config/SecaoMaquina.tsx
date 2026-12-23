// Configurações → Esta máquina: Sistema, Workspaces, Terminal e Sobre.
import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  Cloud,
  CloudDownload,
  CloudUpload,
  Copy,
  ExternalLink,
  Eye,
  EyeOff,
  FileCode,
  FolderOpen,
  FolderPlus,
  Pause,
  Pencil,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import {
  abrirNoNavegador,
  api,
  type Workspace,
  type WorkspaceRedeUi,
  type Workspaces,
  type EstadoRedeUi,
  type EventoRedeTela,
  type Preferencias,
} from "../../api";
import {
  assinarEstadoRede,
  obterEstadoRede,
  obterSnapshotEstadoRede,
  publicarEstadoRede,
} from "../../redeEstadoCompartilhado";
import { avisar, falhou } from "../../ui";
import { abrirJanelaDoWorkspace, WORKSPACE_DA_JANELA, codificarWorkspace } from "../../janela";
import { FONTE_PADRAO, guardarFonteTerminal, instalada, lerFonteTerminal, pilhaDeFontes, SUGESTOES } from "../../fonteTerminal";
import { mudarPerguntarLink, perguntarLink } from "../../linkTerminal";
import { SecaoGeral } from "../Automacao";
import { Marca } from "../Marca";
import { Seletor } from "../Seletor";
import { BlocoConfig, LinhaConfig } from "./Estrutura";
import "../../redeEstilos.css";

/** Pede uma pasta ao sistema (no app). No navegador de teste não há diálogo: devolve null. */
async function escolherPasta(inicial?: string): Promise<string | null> {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const r = await open({ directory: true, defaultPath: inicial });
    return typeof r === "string" ? r : null;
  } catch {
    return null;
  }
}

function slug(s: string) {
  return s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
}

function normalizarCaminho(c: string): string {
  return c.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
}

function encontrarWorkspaceRede(b: Workspace, lista: WorkspaceRedeUi[]): WorkspaceRedeUi | null {
  const alvo = normalizarCaminho(b.caminho);
  const porCaminho = lista.find((r) => r.caminho_local && normalizarCaminho(r.caminho_local) === alvo);
  if (porCaminho) return porCaminho;
  const nomeNorm = b.nome.trim().toLowerCase();
  return (
    lista.find((r) => r.presente_local && r.nome.trim().toLowerCase() === nomeNorm)
    ?? lista.find((r) => r.nome.trim().toLowerCase() === nomeNorm)
    ?? null
  );
}

const TOOLTIP_INVISIVEL =
  "Para o Warp, é como se esta máquina não tivesse este workspace — outros PCs continuam sincronizando entre si normalmente.";

function notificarWorkspacesMudaram() {
  window.dispatchEvent(new Event("atelier:workspaces"));
  window.dispatchEvent(new Event("atelier:dados"));
}

export function SecaoSistema({
  prefs,
  mudar,
  caminho,
  recarregando,
  aoAbrirConfig,
  aoRecarregar,
}: {
  prefs: Preferencias | null;
  mudar: (d: Partial<Preferencias>) => void;
  caminho: string | null;
  recarregando: boolean;
  aoAbrirConfig: () => void;
  aoRecarregar: () => void;
}) {
  return (
    <>
      {prefs && (
        <BlocoConfig
          titulo="Janela e sistema"
          descricao="Como o atelier se comporta na bandeja do sistema e na inicialização."
          alvo="Janela e sistema"
        >
          <div className="cfg-embutido">
            <SecaoGeral prefs={prefs} mudar={mudar} />
          </div>
        </BlocoConfig>
      )}

      <BlocoConfig titulo="Idioma" alvo="Idioma" semPreenchimento>
        <LinhaConfig
          rotulo="Idioma da interface"
          descricao="Por enquanto só português. Quando houver outros, aparecem aqui."
          alvo="Idioma"
        >
          <Seletor className="campo" style={{ width: 220 }} value="pt-BR" disabled aoMudar={() => {}}>
            <option value="pt-BR">Português (Brasil)</option>
          </Seletor>
        </LinhaConfig>
      </BlocoConfig>

      <BlocoConfig
        titulo="Arquivo de configuração (config.toml)"
        descricao="Todas as preferências do atelier ficam neste arquivo TOML. Você pode editá-lo diretamente e recarregar do disco."
        alvo="config.toml"
      >
        {caminho && (
          <div className="cfg-caminho-linha">
            <code className="cfg-caminho-codigo" title={caminho}>{caminho}</code>
            <button
              type="button"
              className="btn-icone"
              title="Copiar caminho"
              aria-label="Copiar caminho do config.toml"
              onClick={() => navigator.clipboard?.writeText(caminho).then(() => avisar("Caminho copiado.")).catch(falhou)}
            >
              <Copy size={14} />
            </button>
          </div>
        )}
        <div className="cfg-acoes">
          <button type="button" className="btn" onClick={aoAbrirConfig}>
            <FileCode size={14} /> Abrir config.toml
          </button>
          <button type="button" className="btn" onClick={aoRecarregar} disabled={recarregando}>
            <RefreshCw size={14} className={recarregando ? "girando" : ""} /> Recarregar do arquivo
          </button>
        </div>
      </BlocoConfig>
    </>
  );
}

export function SecaoWorkspaces({
  aoTrocar,
  aoIrRede,
}: {
  aoTrocar: () => void;
  aoIrRede?: () => void;
}) {
  const [dados, setDados] = useState<Workspaces | null>(null);
  const [carregandoDados, setCarregandoDados] = useState(true);
  const [erroDados, setErroDados] = useState<string | null>(null);
  const [estadoRede, setEstadoRede] = useState<EstadoRedeUi | null>(() => obterSnapshotEstadoRede().estado);
  const [criando, setCriando] = useState(false);
  const [salvandoNova, setSalvandoNova] = useState(false);
  const [recemCriada, setRecemCriada] = useState<{ workspace: Workspace; origem: "criada" | "adicionada" } | null>(null);
  const [abrindoRecemCriada, setAbrindoRecemCriada] = useState(false);
  const [renomeando, setRenomeando] = useState<string | null>(null);
  const [nome, setNome] = useState("");
  const [local, setLocal] = useState("");
  const [localMexido, setLocalMexido] = useState(false);
  const [ocupadoRede, setOcupadoRede] = useState<string | null>(null);
  const [confirmandoLimpar, setConfirmandoLimpar] = useState<string | null>(null);
  const timerWorkspacesRef = useRef<number | null>(null);

  const carregar = useCallback((silencioso = false) => {
    if (!silencioso) {
      setCarregandoDados(true);
      setErroDados(null);
    }
    api
      .workspaces()
      .then((res) => {
        setDados(res);
        setErroDados(null);
      })
      .catch((e) => {
        const msg = e instanceof Error ? e.message : String(e);
        setErroDados(msg);
        if (silencioso) falhou(e);
      })
      .finally(() => {
        if (!silencioso) setCarregandoDados(false);
      });
  }, []);

  const carregarRede = useCallback((forcar = false) => {
    obterEstadoRede({ forcar })
      .then((est) => setEstadoRede(est))
      .catch(() => {});
  }, []);

  useEffect(() => {
    const desassinar = assinarEstadoRede(setEstadoRede);
    carregar();
    carregarRede();
    return desassinar;
  }, [carregar, carregarRede]);

  useEffect(() => {
    const aoRede = (e: Event) => {
      const ev = (e as CustomEvent<EventoRedeTela>).detail;
      const nomeEv = ev?.evento ?? "";
      const estrutural =
        nomeEv === "estado_mudou" ||
        nomeEv === "config_mudou" ||
        nomeEv === "conflito_bancada" ||
        nomeEv === "conflito_bancada_resolvido" ||
        nomeEv.startsWith("bancada_") ||
        nomeEv.startsWith("workspace_");
      if (!estrutural) return;
      if (timerWorkspacesRef.current !== null) {
        window.clearTimeout(timerWorkspacesRef.current);
      }
      timerWorkspacesRef.current = window.setTimeout(() => {
        timerWorkspacesRef.current = null;
        api
          .workspaces()
          .then((res) => {
            setDados(res);
            setErroDados(null);
          })
          .catch(() => {});
      }, 500);
    };
    window.addEventListener("atelier:rede", aoRede);
    return () => {
      window.removeEventListener("atelier:rede", aoRede);
      if (timerWorkspacesRef.current !== null) {
        window.clearTimeout(timerWorkspacesRef.current);
        timerWorkspacesRef.current = null;
      }
    };
  }, []);

  if (!dados) {
    if (carregandoDados) {
      return (
        <BlocoConfig titulo="Workspaces" alvo="Workspaces">
          <p className="dica">Carregando workspaces…</p>
        </BlocoConfig>
      );
    }
    return (
      <BlocoConfig titulo="Workspaces" alvo="Workspaces">
        <div className="rede-alerta erro" role="alert">
          <AlertTriangle size={18} />
          <div className="rede-alerta-corpo">
            <strong>Não foi possível carregar os workspaces</strong>
            <p>{erroDados ?? "Falha de comunicação com o núcleo local do atelier."}</p>
            <div className="rede-acoes">
              <button type="button" className="btn" onClick={() => carregar()}>
                <RefreshCw size={14} /> Tentar novamente
              </button>
            </div>
          </div>
        </div>
      </BlocoConfig>
    );
  }
  const sep = dados.separador;
  const localSugerido = nome.trim() ? `${dados.sugestao}${sep}${slug(nome) || "workspace"}` : "";
  const localFinal = localMexido ? local : localSugerido;

  const redeAtivaOuPausada =
    estadoRede !== null && (estadoRede.estado === "ativa" || estadoRede.estado === "pausada");
  const workspacesRede = estadoRede?.bancadas_rede ?? [];
  const disponiveisNaRede = redeAtivaOuPausada
    ? workspacesRede.filter((b) => b.na_rede && !b.presente_local)
    : [];

  const ativar = async (b: Workspace) => {
    try {
      if (WORKSPACE_DA_JANELA) {
        location.search = `?workspace=${encodeURIComponent(codificarWorkspace(b.caminho))}`;
        return;
      }
      await api.ativarWorkspace(b.caminho);
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  const criar = async () => {
    if (!nome.trim() || (localMexido && !local.trim()) || salvandoNova) return;
    setSalvandoNova(true);
    try {
      // pasta que o usuário não escolheu: o núcleo aloca a livre (workspaces/ e bancadas/), sem reaproveitar destino cadastrado
      const nova = await api.criarWorkspace({ nome: nome.trim(), ...(localMexido ? { caminho: local.trim() } : {}), ativar: false });
      setCriando(false);
      setNome("");
      setLocal("");
      setLocalMexido(false);
      carregar(true);
      carregarRede(true);
      notificarWorkspacesMudaram();
      setRecemCriada({ workspace: nova, origem: "criada" });
    } catch (e) {
      falhou(e);
    } finally {
      setSalvandoNova(false);
    }
  };

  const abrirExistente = async () => {
    if (salvandoNova) return;
    const p = await escolherPasta(dados.sugestao);
    if (!p) return;
    setSalvandoNova(true);
    try {
      const nova = await api.abrirWorkspace(p);
      carregar(true);
      carregarRede(true);
      notificarWorkspacesMudaram();
      setRecemCriada({ workspace: nova, origem: "adicionada" });
    } catch (e) {
      falhou(e);
    } finally {
      setSalvandoNova(false);
    }
  };

  const abrirRecemCriadaEmNovaJanela = async () => {
    if (!recemCriada || abrindoRecemCriada) return;
    const { workspace } = recemCriada;
    setAbrindoRecemCriada(true);
    try {
      await abrirJanelaDoWorkspace(workspace.caminho, workspace.nome);
      setRecemCriada(null);
      avisar(`Workspace “${workspace.nome}” aberto em nova janela.`);
    } catch (e) {
      falhou(e);
    } finally {
      setAbrindoRecemCriada(false);
    }
  };

  const trocarParaRecemCriada = async () => {
    if (!recemCriada || abrindoRecemCriada) return;
    const { workspace } = recemCriada;
    setAbrindoRecemCriada(true);
    try {
      setRecemCriada(null);
      await ativar(workspace);
    } finally {
      setAbrindoRecemCriada(false);
    }
  };

  const publicarWorkspace = async (b: Workspace, chave: string) => {
    setOcupadoRede(chave);
    try {
      await api.redePublicarWorkspace(b.caminho);
      carregarRede(true);
      avisar(`Workspace “${b.nome}” publicado no Warp.`);
    } catch (e) {
      falhou(e);
    } finally {
      setOcupadoRede(null);
    }
  };

  const alterarVisibilidade = async (info: WorkspaceRedeUi, oculta: boolean) => {
    setOcupadoRede(info.bancada_id);
    try {
      const novoEstado = await api.redeOcultarWorkspace(info.bancada_id, oculta);
      publicarEstadoRede(novoEstado);
      setEstadoRede(novoEstado);
      setConfirmandoLimpar((atual) => (atual === info.bancada_id ? null : atual));
      avisar(
        oculta
          ? `Workspace “${info.nome}” marcado como invisível neste PC.`
          : `Workspace “${info.nome}” voltou a ficar visível neste PC.`,
      );
    } catch (e) {
      falhou(e);
    } finally {
      setOcupadoRede(null);
    }
  };

  const alterarSync = async (
    info: WorkspaceRedeUi,
    sincronizar: boolean,
    removerLocal = false,
  ) => {
    setOcupadoRede(info.bancada_id);
    try {
      const novoEstado = await api.redeAlterarSincronizacaoWorkspace(
        info.bancada_id,
        sincronizar,
        removerLocal,
      );
      publicarEstadoRede(novoEstado);
      setEstadoRede(novoEstado);
      setConfirmandoLimpar(null);
      carregar(true);
      notificarWorkspacesMudaram();
      if (sincronizar) {
        const atualizada = (novoEstado.bancadas_rede ?? []).find((x) => x.bancada_id === info.bancada_id);
        if (atualizada?.tem_conflito) {
          avisar(`Conflito detectado ao sincronizar “${info.nome}”. Resolva em Configurações → Warp.`);
        } else {
          avisar(`Workspace “${info.nome}” sincronizando neste computador.`);
        }
      } else if (removerLocal) {
        avisar(`Sincronização interrompida e arquivos locais de “${info.nome}” removidos deste PC.`);
      } else {
        avisar(`Sincronização de “${info.nome}” pausada neste PC (arquivos locais mantidos).`);
      }
    } catch (e) {
      falhou(e);
    } finally {
      setOcupadoRede(null);
    }
  };

  const renderBadgeRede = (info: WorkspaceRedeUi) => {
    if (info.tem_conflito) {
      return <span className="tag cor-yellow">Conflito pendente</span>;
    }
    if (info.oculta_local) {
      return <span className="tag cor-gray">Invisível neste PC</span>;
    }
    if (info.na_rede && info.sincronizando) {
      return <span className="tag cor-green">Sincronizando</span>;
    }
    if (info.na_rede && !info.sincronizando) {
      return <span className="tag cor-yellow">Pausada neste PC</span>;
    }
    return <span className="tag cor-gray">Só neste PC</span>;
  };

  return (
    <>
      <BlocoConfig
        titulo="Novo workspace"
        descricao="Crie uma pasta limpa (só a visão Todos os documentos) ou abra uma pasta que já é workspace."
        alvo="Novo workspace"
        acoes={
          <>
            <button
              type="button"
              className={`btn${criando ? "" : " primario"}`}
              onClick={() => setCriando((v) => !v)}
            >
              <Plus size={14} /> {criando ? "Fechar" : "Novo workspace"}
            </button>
            <button type="button" className="btn" onClick={abrirExistente} disabled={salvandoNova}>
              <FolderOpen size={14} /> Abrir pasta existente…
            </button>
          </>
        }
      >
        {recemCriada && (
          <div className="cfg-workspace-criada" role="status" aria-live="polite">
            <div className="cfg-workspace-criada-texto">
              <strong>
                Workspace “{recemCriada.workspace.nome}”{" "}
                {recemCriada.origem === "criada" ? "criado" : "adicionado"}.
              </strong>
              <p>Como você quer abrir?</p>
            </div>
            <div className="cfg-acoes">
              <button
                type="button"
                className="btn primario"
                disabled={abrindoRecemCriada}
                onClick={abrirRecemCriadaEmNovaJanela}
              >
                <ExternalLink size={14} /> Abrir em nova janela
              </button>
              <button
                type="button"
                className="btn"
                disabled={abrindoRecemCriada}
                onClick={trocarParaRecemCriada}
              >
                Trocar nesta janela
              </button>
              <button
                type="button"
                className="btn"
                disabled={abrindoRecemCriada}
                onClick={() => setRecemCriada(null)}
              >
                Ficar aqui
              </button>
            </div>
          </div>
        )}
        {criando && (
          <div className="nova-workspace">
            <label>
              <span>Nome</span>
              <input
                className="campo"
                autoFocus
                placeholder="Ex.: Trabalho, Fábrica, Pessoal"
                value={nome}
                onChange={(e) => setNome(e.target.value)}
                onKeyDown={(e) => { if (e.key === "Enter" && nome.trim()) criar(); }}
              />
            </label>
            <label>
              <span>Pasta</span>
              <div style={{ display: "flex", gap: 6 }}>
                <input
                  className="campo mono"
                  placeholder={`${dados.sugestao}${sep}...`}
                  value={localFinal}
                  onChange={(e) => { setLocal(e.target.value); setLocalMexido(true); }}
                />
                <button
                  type="button"
                  className="btn"
                  onClick={async () => {
                    const p = await escolherPasta(dados.sugestao);
                    if (p) { setLocal(nome.trim() ? `${p}${sep}${slug(nome)}` : p); setLocalMexido(true); }
                  }}
                >
                  <FolderOpen size={14} /> Escolher…
                </button>
              </div>
              {!localMexido && <small className="dica">Se já houver uma pasta com esse nome, o atelier usa a próxima livre (-2, -3…).</small>}
            </label>
            <div className="cfg-acoes" style={{ marginTop: 2 }}>
              <button type="button" className="btn primario" onClick={criar} disabled={!nome.trim() || salvandoNova}>
                <FolderPlus size={14} /> {salvandoNova ? "Criando…" : "Criar workspace"}
              </button>
              <button
                type="button"
                className="btn"
                disabled={salvandoNova}
                onClick={() => { setCriando(false); setNome(""); setLocal(""); setLocalMexido(false); }}
              >
                Cancelar
              </button>
            </div>
          </div>
        )}
      </BlocoConfig>

      <BlocoConfig
        titulo="Workspaces cadastrados"
        descricao="Cada workspace é uma pasta com tudo dentro: o banco (atelier.db) e as pastas dos itens. Para backup, copie a pasta."
        alvo="Workspaces"
      >
        <div className="workspaces-lista">
          {dados.workspaces.map((b) => {
            const ativa = dados.ativa?.caminho === b.caminho;
            const infoRede = redeAtivaOuPausada ? encontrarWorkspaceRede(b, workspacesRede) : null;
            const chaveOcupado = infoRede?.bancada_id ?? b.caminho;
            const ocupado = ocupadoRede === chaveOcupado || ocupadoRede === b.caminho;
            const mostrandoConfirmLimpar = infoRede !== null && confirmandoLimpar === infoRede.bancada_id;
            const outrosDispositivos = infoRede
              ? infoRede.em_dispositivos.filter(
                  (d) =>
                    !estadoRede?.device_nome
                    || d.trim().toLowerCase() !== estadoRede.device_nome.trim().toLowerCase(),
                )
              : [];
            const semCopiaConfirmada = infoRede !== null && infoRede.outros_pares_com_bancada === 0;

            return (
              <div key={b.caminho} className={`workspace-card${ativa ? " ativa" : ""}`}>
                <div className="workspace-linha">
                  <div className="workspace-icone">{b.nome.slice(0, 1).toUpperCase()}</div>
                  <div className="workspace-info">
                    {renomeando === b.caminho ? (
                      <input
                        className="campo"
                        autoFocus
                        defaultValue={b.nome}
                        onBlur={async (e) => {
                          setRenomeando(null);
                          if (e.target.value.trim() && e.target.value !== b.nome) {
                            await api.renomearWorkspace(b.caminho, e.target.value).catch(falhou);
                            carregar(true);
                            carregarRede(true);
                            notificarWorkspacesMudaram();
                          }
                        }}
                        onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
                      />
                    ) : (
                      <div className="workspace-nome">
                        {b.nome} {ativa && <span className="selo">aberto</span>}
                      </div>
                    )}
                    <div className="workspace-caminho">{b.caminho}</div>
                  </div>
                  <button type="button" className="btn-icone" title="Renomear" onClick={() => setRenomeando(b.caminho)}>
                    <Pencil size={14} />
                  </button>
                  <button type="button" className="btn-icone" title="Abrir a pasta" onClick={() => api.abrirPasta(b.caminho).catch(falhou)}>
                    <FolderOpen size={14} />
                  </button>
                  {!ativa && (
                    <>
                      <button type="button" className="btn" onClick={() => ativar(b)}>Abrir</button>
                      <button
                        type="button"
                        className="btn-icone"
                        title="Tirar da lista (não apaga nada do disco)"
                        onClick={async () => {
                          await api.removerWorkspace(b.caminho).catch(falhou);
                          carregar(true);
                          carregarRede(true);
                          notificarWorkspacesMudaram();
                        }}
                      >
                        <X size={14} />
                      </button>
                    </>
                  )}
                </div>

                {infoRede && (
                  <div className="workspace-rede-barra">
                    <div className="rede-sync-status">
                      {renderBadgeRede(infoRede)}
                      {infoRede.na_rede && infoRede.sincronizando && !infoRede.oculta_local && infoRede.em_dispositivos.length > 0 && (
                        <span className="rede-sync-dispositivos">
                          Em: {infoRede.em_dispositivos.join(", ")}
                        </span>
                      )}
                    </div>

                    <div className="rede-sync-acoes">
                      {infoRede.oculta_local ? (
                        <button
                          type="button"
                          className="btn rede-btn-compacto"
                          disabled={ocupado}
                          title="Volta a exibir este workspace para o Warp neste computador."
                          onClick={() => alterarVisibilidade(infoRede, false)}
                        >
                          <Eye size={13} /> Tornar visível
                        </button>
                      ) : !infoRede.na_rede ? (
                        <>
                          <button
                            type="button"
                            className="btn rede-btn-compacto"
                            disabled={ocupado}
                            onClick={() => publicarWorkspace(b, chaveOcupado)}
                          >
                            <CloudUpload size={13} /> Publicar no Warp
                          </button>
                          <button
                            type="button"
                            className="btn rede-btn-discreto"
                            disabled={ocupado}
                            title={TOOLTIP_INVISIVEL}
                            onClick={() => alterarVisibilidade(infoRede, true)}
                          >
                            <EyeOff size={13} /> Tornar invisível
                          </button>
                        </>
                      ) : infoRede.sincronizando ? (
                        <>
                          <button
                            type="button"
                            className="btn rede-btn-compacto"
                            disabled={ocupado}
                            title="Para de sincronizar neste computador mantendo os arquivos locais (nunca apaga nos outros PCs)."
                            onClick={() => alterarSync(infoRede, false, false)}
                          >
                            <Pause size={13} /> Parar sync
                          </button>
                          <button
                            type="button"
                            className="btn rede-btn-discreto"
                            disabled={ocupado}
                            title={TOOLTIP_INVISIVEL}
                            onClick={() => alterarVisibilidade(infoRede, true)}
                          >
                            <EyeOff size={13} /> Tornar invisível
                          </button>
                          <button
                            type="button"
                            className="btn rede-btn-compacto perigo"
                            disabled={ocupado}
                            onClick={() =>
                              setConfirmandoLimpar((atual) =>
                                atual === infoRede.bancada_id ? null : infoRede.bancada_id,
                              )
                            }
                          >
                            <Trash2 size={13} /> Limpar deste PC
                          </button>
                        </>
                      ) : (
                        <>
                          {infoRede.tem_conflito && aoIrRede ? (
                            <button
                              type="button"
                              className="btn rede-btn-compacto"
                              disabled={ocupado}
                              onClick={aoIrRede}
                            >
                              <AlertTriangle size={13} /> Resolver conflito
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="btn rede-btn-compacto"
                              disabled={ocupado}
                              onClick={() => alterarSync(infoRede, true, false)}
                            >
                              <Cloud size={13} /> Sincronizar aqui
                            </button>
                          )}
                          <button
                            type="button"
                            className="btn rede-btn-discreto"
                            disabled={ocupado}
                            title={TOOLTIP_INVISIVEL}
                            onClick={() => alterarVisibilidade(infoRede, true)}
                          >
                            <EyeOff size={13} /> Tornar invisível
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                )}

                {infoRede && mostrandoConfirmLimpar && (
                  <div
                    className={`workspace-limpar-confirm${semCopiaConfirmada ? " perigo" : ""}`}
                    role="alertdialog"
                    aria-label={`Confirmar limpeza local de ${b.nome}`}
                  >
                    <div className="workspace-limpar-texto">
                      <AlertTriangle size={16} />
                      {semCopiaConfirmada ? (
                        <p>
                          Atenção: nenhum outro computador confirmou cópia sincronizada deste workspace. Limpar os
                          arquivos deste computador pode causar perda de dados se você não tiver backup.
                        </p>
                      ) : (
                        <p>
                          Este workspace continua salvo em:{" "}
                          <strong>
                            {outrosDispositivos.length > 0
                              ? outrosDispositivos.join(", ")
                              : `${infoRede.outros_pares_com_bancada} outro(s) computador(es)`}
                          </strong>
                          . Parar de sincronizar e apagar apenas os arquivos locais deste computador?
                        </p>
                      )}
                    </div>
                    <div className="rede-acoes">
                      <button
                        type="button"
                        className="btn perigo rede-btn-compacto"
                        disabled={ocupado}
                        onClick={() => alterarSync(infoRede, false, true)}
                      >
                        <Trash2 size={13} /> {ocupado ? "Limpando…" : "Confirmar limpeza deste PC"}
                      </button>
                      <button
                        type="button"
                        className="btn rede-btn-compacto"
                        disabled={ocupado}
                        onClick={() => setConfirmandoLimpar(null)}
                      >
                        Cancelar
                      </button>
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </BlocoConfig>

      {disponiveisNaRede.length > 0 && (
        <BlocoConfig
          titulo="Disponíveis no Warp (em outros computadores)"
          descricao="Workspaces que existem no seu Warp, mas ainda não estão neste computador. Escolha quais deseja trazer para cá."
          alvo="Disponíveis no Warp"
        >
          <div className="workspaces-lista">
            {disponiveisNaRede.map((b) => {
              const ocupado = ocupadoRede === b.bancada_id;
              return (
                <div key={b.bancada_id} className="workspace-linha">
                  <div className="rede-disponivel-icone" aria-hidden="true">
                    <Cloud size={15} />
                  </div>
                  <div className="workspace-info">
                    <div className="workspace-nome">
                      {b.nome}
                      {b.tem_conflito && <span className="tag cor-yellow">Conflito pendente</span>}
                      {b.oculta_local && <span className="tag cor-gray">Invisível neste PC</span>}
                    </div>
                    <div className="workspace-caminho">
                      {b.em_dispositivos.length > 0
                        ? `Em: ${b.em_dispositivos.join(", ")}`
                        : "No Warp"}
                    </div>
                  </div>
                  <div className="rede-sync-acoes">
                    {b.oculta_local ? (
                      <button
                        type="button"
                        className="btn rede-btn-compacto"
                        disabled={ocupado}
                        title="Volta a exibir este workspace para o Warp neste computador."
                        onClick={() => alterarVisibilidade(b, false)}
                      >
                        <Eye size={13} /> Tornar visível
                      </button>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="btn primario rede-btn-compacto"
                          disabled={ocupado}
                          onClick={() => alterarSync(b, true, false)}
                        >
                          <CloudDownload size={13} /> {ocupado ? "Sincronizando…" : "Sincronizar neste PC"}
                        </button>
                        <button
                          type="button"
                          className="btn rede-btn-discreto"
                          disabled={ocupado}
                          title={TOOLTIP_INVISIVEL}
                          onClick={() => alterarVisibilidade(b, true)}
                        >
                          <EyeOff size={13} /> Tornar invisível
                        </button>
                      </>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </BlocoConfig>
      )}
    </>
  );
}

const ic = (n: number) => String.fromCodePoint(n);
// ícones Nerd Font reais (vêm embutidos no app): pasta, ramo do git, check e a seta do Powerline
const ICONE_PASTA = ic(0xf07c);
const ICONE_RAMO = ic(0xe725);
const ICONE_CHECK = ic(0xf00c);
const SETA_POWERLINE = ic(0xe0b0);

const FONTE_PERSONALIZADA = "__personalizada__";

export function SecaoTerminal() {
  const [f, setF] = useState(lerFonteTerminal);
  const [instaladas] = useState(() => SUGESTOES.filter((n) => n !== FONTE_PADRAO.familia && instalada(n)));
  const [personalizada, setPersonalizada] = useState(() => {
    const atual = lerFonteTerminal().familia;
    return atual !== FONTE_PADRAO.familia && !SUGESTOES.some((n) => n === atual && instalada(n));
  });
  const [perguntar, setPerguntar] = useState(perguntarLink);

  const mudar = (d: Partial<typeof f>) => {
    const novo = { ...f, ...d };
    setF(novo);
    guardarFonteTerminal(novo);
  };

  const valorSeletor = personalizada ? FONTE_PERSONALIZADA : f.familia;
  const existe = instalada(f.familia);

  const aoEscolherFonte = (v: string) => {
    if (v === FONTE_PERSONALIZADA) {
      setPersonalizada(true);
    } else {
      setPersonalizada(false);
      mudar({ familia: v });
    }
  };

  return (
    <>
      <BlocoConfig
        titulo="Fonte e prévia"
        descricao="Vale para todos os terminais e agentes desta máquina, na hora. Os ícones Nerd Font (Starship, oh-my-posh, Powerline, git, pastas) já vêm embutidos no atelier e funcionam com qualquer fonte escolhida: não precisa instalar nada."
        alvo="Fonte"
        acoes={
          (f.familia !== FONTE_PADRAO.familia || f.tamanho !== FONTE_PADRAO.tamanho || personalizada) ? (
            <button
              type="button"
              className="btn"
              onClick={() => { setPersonalizada(false); mudar(FONTE_PADRAO); }}
            >
              Voltar ao padrão
            </button>
          ) : undefined
        }
      >
        <div className="cfg-acoes">
          <Seletor
            className="campo"
            style={{ width: 290 }}
            value={valorSeletor}
            comBusca={instaladas.length > 6}
            placeholderBusca="Filtrar fontes…"
            aria-label="Fonte do terminal"
            aoMudar={aoEscolherFonte}
          >
            <option value={FONTE_PADRAO.familia}>Padrão do atelier ({FONTE_PADRAO.familia})</option>
            {instaladas.length > 0 && (
              <optgroup label="Instaladas nesta máquina">
                {instaladas.map((n) => (
                  <option key={n} value={n}>{n}</option>
                ))}
              </optgroup>
            )}
            <option value={FONTE_PERSONALIZADA}>Personalizada…</option>
          </Seletor>

          <label className="auto-campos" style={{ margin: 0 }}>
            Tamanho{" "}
            <input
              type="number"
              min={8}
              max={32}
              value={f.tamanho}
              onChange={(e) => mudar({ tamanho: Number(e.target.value) || FONTE_PADRAO.tamanho })}
            />
          </label>
        </div>

        {personalizada && (
          <div className="cfg-acoes">
            <input
              className="campo"
              style={{ width: 290 }}
              autoFocus
              value={f.familia}
              onChange={(e) => mudar({ familia: e.target.value })}
              placeholder="Nome exato da fonte instalada…"
              aria-label="Nome da fonte personalizada"
            />
          </div>
        )}

        {f.familia.trim() && !existe && (
          <p className="dica cfg-aviso-erro">
            Esta fonte não está instalada nesta máquina: o terminal usa a próxima da fila.
          </p>
        )}

        <pre
          className="cfg-previa-terminal"
          style={{ fontFamily: pilhaDeFontes(f.familia), fontSize: f.tamanho }}
          aria-label="Prévia do terminal com a fonte e os ícones Nerd Font"
        >
          <span style={{ color: "var(--t-blue)" }}>{ICONE_PASTA} ~/projetos/atelier</span>{" "}
          <span style={{ color: "var(--t-purple)" }}>{ICONE_RAMO} main</span>{" "}
          <span style={{ color: "var(--t-green)" }}>{ICONE_CHECK}</span>{" "}
          <span style={{ color: "var(--t-green)" }}>{SETA_POWERLINE}</span> git status{"\n"}
          ação, café, 0O1lI {"{}"} =&gt; != -&gt;
        </pre>
      </BlocoConfig>

      <BlocoConfig titulo="Links" alvo="Links">
        <label className="cfg-check-linha">
          <input
            type="checkbox"
            checked={perguntar}
            onChange={(e) => { setPerguntar(e.target.checked); mudarPerguntarLink(e.target.checked); }}
          />
          <span>Perguntar antes de abrir um link do terminal (Ctrl+clique) no navegador</span>
        </label>
      </BlocoConfig>
    </>
  );
}

export function SecaoSobre() {
  return (
    <BlocoConfig titulo="Sobre o atelier" alvo="Sobre o atelier">
      <div className="cfg-secao-sobre-topo">
        <Marca />
        <div>
          <div className="sobre-nome">
            atelier <span className="tag cor-blue">v{__VERSAO__}</span>
          </div>
          <p className="dica" style={{ margin: "4px 0 0" }}>
            Sistema pessoal de gestão sob medida, com gerenciamento visual e controle total para agentes de IA via MCP.
          </p>
        </div>
      </div>

      <div className="cfg-acoes">
        <button type="button" className="btn" onClick={() => abrirNoNavegador("https://github.com/dunebuddy/atelier")}>
          <ExternalLink size={14} /> Repositório no GitHub
        </button>
        <button type="button" className="btn" onClick={() => abrirNoNavegador("https://github.com/dunebuddy/atelier/issues")}>
          <ExternalLink size={14} /> Issues e sugestões
        </button>
      </div>

      <p className="dica" style={{ marginBottom: 0 }}>
        Código aberto em <code>github.com/dunebuddy/atelier</code> · Licença MIT.
      </p>
    </BlocoConfig>
  );
}
