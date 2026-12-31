// Configurações → Agentes & MCPs:
// - Aba 1 (Agentes): topo de 1 linha + acordeão unificado por agente (CLI + MCP do atelier + Hook + Conversa).
// - Aba 2 (Servidores MCP externos): servidores MCP de terceiros e login/OAuth.
import { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle, Bot, CheckCircle2, ChevronDown, ChevronRight, Copy,
  KeyRound, Plug, RefreshCw, Waypoints,
} from "lucide-react";
import {
  api, type Agente, type AgenteCli, type HookAgente, type Integracoes, type UsoAgente,
} from "../../api";
import { notificar } from "../../notificacoes";
import { avisar, falhou } from "../../ui";
import { Selo } from "../conversa/agentes";
import { abrirLoginAgente, apiConversa, type SituacaoAgente } from "../conversa/Conversa";
import { CONVERSA_DA_INTEGRACAO, LinhaConversa } from "../conversa/Config";
import { Interruptor } from "../Automacao";
import { McpsAgentes } from "../McpsAgentes";
import { AbasConfig, BlocoConfig, LinhaConfig } from "./Estrutura";
import type { AbaAgentes } from "./mapaConfig";

const SITUACAO_MCP: Record<Agente["situacao"], { rotulo: string; cor: string }> = {
  instalado: { rotulo: "Instalado", cor: "green" },
  desatualizado: { rotulo: "Caminho antigo", cor: "yellow" },
  disponivel: { rotulo: "Disponível", cor: "blue" },
  ausente: { rotulo: "Não encontrado", cor: "gray" },
  manual: { rotulo: "Manual", cor: "purple" },
};

type SeloConsolidado = {
  rotulo: "Pronto" | "Atualizar MCP" | "Falta login" | "Não configurado";
  cor: "green" | "yellow" | "orange" | "gray";
};

function seloConsolidadoDe(a: Agente, conv?: SituacaoAgente): SeloConsolidado {
  if (a.situacao === "desatualizado") {
    return { rotulo: "Atualizar MCP", cor: "yellow" };
  }
  if (conv && (conv.acao === "login" || conv.precisa_login)) {
    return { rotulo: "Falta login", cor: "orange" };
  }
  if (a.situacao === "instalado" || conv?.pronto) {
    return { rotulo: "Pronto", cor: "green" };
  }
  return { rotulo: "Não configurado", cor: "gray" };
}

function SecaoListaAgentes() {
  const [dados, setDados] = useState<Integracoes | null>(null);
  const [clis, setClis] = useState<AgenteCli[]>([]);
  const [hooks, setHooks] = useState<HookAgente[]>([]);
  const [conversa, setConversa] = useState<SituacaoAgente[] | null>(null);
  const [expandido, setExpandido] = useState<string | null>(null);
  const [tecnicosAberto, setTecnicosAberto] = useState<Record<string, boolean>>({});
  const [ocupadoMcp, setOcupadoMcp] = useState<string | null>(null);
  const [ocupadoHook, setOcupadoHook] = useState<string | null>(null);
  const [detectando, setDetectando] = useState(false);
  const [verTodos, setVerTodos] = useState(false);
  // Code Mode do MCP do atelier (preferência `mcp_code_mode`, padrão ligado); null = ainda carregando
  const [codeMode, setCodeMode] = useState<boolean | null>(null);
  const [testes, setTestes] = useState<
    Record<string, { ok: boolean; versao?: string; erro?: string | null } | "testando">
  >({});

  const carregar = useCallback(() => {
    return Promise.all([
      api.integracoes().then(setDados),
      api.agentes().then((r) => setClis(r.agentes)),
      api.hooks().then(setHooks).catch(() => setHooks([])),
      apiConversa.agentes().then(setConversa).catch(() => setConversa([])),
      api.preferencias().then((p) => setCodeMode(p.mcp_code_mode ?? true)).catch(() => setCodeMode(true)),
    ]).catch(falhou);
  }, []);

  useEffect(() => { carregar(); }, [carregar]);

  const testar = async (id: string) => {
    setTestes((t) => ({ ...t, [id]: "testando" }));
    const r = await api.testarAgente(id).catch((e) => ({ ok: false, erro: String(e) }));
    setTestes((t) => ({ ...t, [id]: r }));
  };

  const detectarTodos = async () => {
    setDetectando(true);
    try {
      await carregar();
      const r = await api.agentes().catch(() => null);
      await Promise.all((r?.agentes ?? []).filter((a) => a.detectado).map((a) => testar(a.id)));
    } finally {
      setDetectando(false);
    }
  };

  const usar = async (id: string, d: UsoAgente) => {
    try {
      const prefs = await api.preferencias();
      await api.mudarPreferencias({ agentes: { ...prefs.agentes, [id]: { ...prefs.agentes?.[id], ...d } } });
      setClis((await api.agentes()).agentes);
    } catch (e) {
      falhou(e);
    }
  };

  const mudarCodeMode = async (v: boolean) => {
    const antes = codeMode;
    setCodeMode(v);
    try {
      await api.mudarPreferencias({ mcp_code_mode: v });
    } catch (e) {
      setCodeMode(antes);
      falhou(e);
    }
  };

  const agirMcp = async (a: Agente, instalar: boolean) => {
    setOcupadoMcp(a.id);
    try {
      if (instalar) await api.instalarIntegracao(a.id);
      else await api.removerIntegracao(a.id);
      await carregar();
    } catch (e) {
      falhou(e);
    } finally {
      setOcupadoMcp(null);
    }
  };

  const agirHook = async (h: HookAgente, remover: boolean) => {
    setOcupadoHook(h.id);
    try {
      const r = remover ? await api.removerHook(h.id) : await api.instalarHook(h.id);
      const estado = remover ? "removidos" : h.desatualizado ? "atualizados" : "instalados";
      notificar({
        msg: `${h.nome}: hooks ${estado} (${r.arquivo}). Vale para agentes abertos daqui em diante.`,
        nivel: "info",
        assunto: "app",
      });
      await carregar();
    } catch (e) {
      falhou(e);
    } finally {
      setOcupadoHook(null);
    }
  };

  if (!dados) {
    return (
      <BlocoConfig alvo="Agentes">
        <p className="dica" style={{ margin: 0 }}>Procurando agentes nesta máquina…</p>
      </BlocoConfig>
    );
  }

  const ordem: Record<Agente["situacao"], number> = {
    instalado: 0,
    desatualizado: 1,
    disponivel: 2,
    manual: 3,
    ausente: 4,
  };
  const lista = [...dados.agentes]
    .sort((x, y) => ordem[x.situacao] - ordem[y.situacao])
    .filter((a) => verTodos || a.situacao !== "ausente");
  const escondidos = dados.agentes.filter((a) => a.situacao === "ausente").length;

  return (
    <div className="cfg-ag-wrap" data-alvo="Agentes">
      {/* Topo de 1 linha só: status do servidor MCP + Detectar todos */}
      <div className={`cfg-ag-topo${dados.servidor_existe ? "" : " falta"}`}>
        <div className="cfg-ag-servidor" title={dados.servidor}>
          {dados.servidor_existe ? (
            <CheckCircle2 size={15} className="cfg-ag-servidor-ok" />
          ) : (
            <AlertTriangle size={15} className="cfg-ag-servidor-erro" />
          )}
          <span className="cfg-ag-servidor-texto">
            {dados.servidor_existe ? "Servidor MCP pronto" : "Servidor MCP não encontrado"}
          </span>
          {!dados.servidor_existe && (
            <code className="cfg-ag-servidor-caminho">{dados.servidor}</code>
          )}
        </div>
        <button type="button" className="btn" onClick={detectarTodos} disabled={detectando}>
          <RefreshCw size={13} className={detectando ? "girando" : ""} /> Detectar todos
        </button>
      </div>

      {/* Modo do servidor MCP do atelier: vale para sessões novas (env ATELIER_MCP_MODO) */}
      <BlocoConfig alvo="Code Mode no MCP do atelier (QuickJS)">
        <LinhaConfig
          rotulo="Code Mode no MCP do atelier (QuickJS)"
          descricao={
            <>
              Substitui as 41 ferramentas de workspace por <code>api_doc</code> + <code>executar</code> num sandbox
              JavaScript isolado (mantendo <code>segredo</code>/<code>segredos</code> fora do sandbox). Economiza ~93% de
              tokens de schema por turno. Desligue para voltar às 41 ferramentas clássicas em novas sessões.
            </>
          }
          alvo="Code Mode no MCP do atelier (QuickJS)"
        >
          <Interruptor ligado={codeMode ?? true} aoMudar={mudarCodeMode} />
        </LinhaConfig>
      </BlocoConfig>

      {/* Lista unificada (acordeão): 1 linha compacta por agente */}
      <div className="cfg-ag-lista">
        {lista.map((a) => {
          const convId = CONVERSA_DA_INTEGRACAO[a.id];
          const conv = convId ? conversa?.find((x) => x.id === convId) : undefined;
          const hook = hooks.find((x) => x.id === a.id);
          const cli = clis.find((x) => x.id === a.id);
          const aberto = expandido === a.id;
          const selo = seloConsolidadoDe(a, conv);
          const mcpInstalado = a.situacao === "instalado" || a.situacao === "desatualizado";
          const precisaLogin = !!conv && (conv.acao === "login" || !!conv.precisa_login);
          const mcpStatus = SITUACAO_MCP[a.situacao];
          const teste = testes[a.id];
          const tecAberto = !!tecnicosAberto[a.id];

          const ativos: string[] = [];
          if (mcpInstalado) ativos.push("MCP");
          if (hook?.instalado) ativos.push("Hook");
          if (conv?.pronto) ativos.push("Conversa");

          // Ação rápida direta na linha fechada quando há pendência clara
          let acaoRapida: React.ReactNode = null;
          if (a.situacao === "desatualizado" && a.automatico) {
            acaoRapida = (
              <button
                type="button"
                className="btn primario cfg-ag-btn-mini"
                disabled={ocupadoMcp != null}
                onClick={(e) => { e.stopPropagation(); agirMcp(a, true); }}
              >
                {ocupadoMcp === a.id ? "Atualizando…" : "Atualizar"}
              </button>
            );
          } else if (precisaLogin && convId) {
            acaoRapida = (
              <button
                type="button"
                className="btn primario cfg-ag-btn-mini"
                onClick={(e) => { e.stopPropagation(); abrirLoginAgente(convId); }}
              >
                <KeyRound size={12} /> Entrar
              </button>
            );
          } else if (a.automatico && !mcpInstalado && a.situacao !== "ausente") {
            acaoRapida = (
              <button
                type="button"
                className="btn primario cfg-ag-btn-mini"
                disabled={ocupadoMcp != null || !dados.servidor_existe}
                onClick={(e) => { e.stopPropagation(); agirMcp(a, true); }}
              >
                {ocupadoMcp === a.id ? "Instalando…" : "Instalar"}
              </button>
            );
          }

          return (
            <div key={a.id} className={`cfg-ag-item${aberto ? " aberto" : ""}`}>
              <div
                role="button"
                tabIndex={0}
                className="cfg-ag-cabeca"
                aria-expanded={aberto}
                onClick={() => setExpandido(aberto ? null : a.id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    setExpandido(aberto ? null : a.id);
                  }
                }}
              >
                <span className="cfg-ag-icone">
                  {convId ? <Selo agente={convId} tamanho={18} /> : <Bot size={15} />}
                </span>
                <span className="cfg-ag-nome">{a.nome}</span>
                <span className={`tag cor-${selo.cor}`}>{selo.rotulo}</span>
                {ativos.length > 0 && (
                  <span className="cfg-ag-ativos">{ativos.join(" · ")}</span>
                )}
                <span className="cfg-ag-espaco" />
                {acaoRapida}
                <ChevronDown size={15} className={`cfg-ag-seta${aberto ? " aberta" : ""}`} />
              </div>

              {aberto && (
                <div className="cfg-ag-corpo">
                  {a.erro && <div className="agente-nota erro">{a.erro}</div>}

                  {/* Conectar no atelier */}
                  <div className="cfg-ag-grupo">
                    <div className="cfg-ag-grupo-titulo">Conectar no atelier</div>
                    <div className="cfg-ag-con-lista">
                      {/* 1. MCP do atelier */}
                      <div className="cfg-ag-con-linha">
                        <div className="cfg-ag-con-info">
                          <div className="cfg-ag-con-topo">
                            <span className="cfg-ag-con-nome">MCP do atelier</span>
                            <span className={`tag cor-${mcpStatus.cor}`}>{mcpStatus.rotulo}</span>
                            {!a.confirmado && (
                              <span
                                className="selo-aviso"
                                title="Caminho ou formato não confirmado na documentação oficial"
                              >
                                não confirmado
                              </span>
                            )}
                          </div>
                          <span className="cfg-ag-con-det">
                            Permite buscar, ler, criar e anotar documentos no workspace aberto.
                          </span>
                        </div>
                        <div className="cfg-ag-con-acoes">
                          {a.automatico ? (
                            mcpInstalado ? (
                              <>
                                {a.situacao === "desatualizado" && (
                                  <button
                                    type="button"
                                    className="btn primario"
                                    disabled={ocupadoMcp != null}
                                    onClick={() => agirMcp(a, true)}
                                  >
                                    {ocupadoMcp === a.id ? "Atualizando…" : "Atualizar"}
                                  </button>
                                )}
                                <button
                                  type="button"
                                  className="btn perigo"
                                  disabled={ocupadoMcp != null}
                                  onClick={() => agirMcp(a, false)}
                                >
                                  {ocupadoMcp === a.id ? "…" : "Remover"}
                                </button>
                              </>
                            ) : (
                              <button
                                type="button"
                                className="btn primario"
                                disabled={ocupadoMcp != null || !dados.servidor_existe}
                                onClick={() => agirMcp(a, true)}
                              >
                                {ocupadoMcp === a.id ? "Instalando…" : "Instalar"}
                              </button>
                            )
                          ) : (
                            <span className="cfg-ag-con-det">Configuração manual (ver detalhes técnicos)</span>
                          )}
                        </div>
                      </div>

                      {/* 2. Hook de status (somente se o agente suporta hooks) */}
                      {hook && (
                        <div className="cfg-ag-con-linha">
                          <div className="cfg-ag-con-info">
                            <div className="cfg-ag-con-topo">
                              <span className="cfg-ag-con-nome">Hook de status</span>
                              <span className={`tag cor-${hook.desatualizado ? "yellow" : hook.instalado ? "green" : "gray"}`}>
                                {hook.desatualizado ? "Desatualizado" : hook.instalado ? "Instalado" : "Não instalado"}
                              </span>
                            </div>
                            <span className="cfg-ag-con-det">
                              Avisa quando: {hook.eventos}.
                            </span>
                            {hook.aviso && (
                              <span className="cfg-ag-con-aviso">{hook.aviso}</span>
                            )}
                            {hook.desatualizado && hook.motivo_desatualizado && (
                              <span className="cfg-ag-con-aviso">{hook.motivo_desatualizado}</span>
                            )}
                          </div>
                          <div className="cfg-ag-con-acoes">
                            {hook.desatualizado && (
                              <button type="button" className="btn primario" disabled={ocupadoHook != null}
                                onClick={() => agirHook(hook, false)}>
                                Atualizar hooks
                              </button>
                            )}
                            <button
                              type="button"
                              className={`btn${hook.instalado ? " perigo" : " primario"}`}
                              disabled={ocupadoHook != null}
                              onClick={() => agirHook(hook, hook.instalado)}
                            >
                              {ocupadoHook === hook.id
                                ? "…"
                                : hook.instalado
                                  ? "Remover"
                                  : hook.aviso
                                    ? "Trocar pelo do atelier"
                                    : "Instalar"}
                            </button>
                          </div>
                        </div>
                      )}

                      {/* 3. Conversa no atelier */}
                      {convId && (
                        <LinhaConversa integracao={a.id} situacao={conversa} aoMudar={setConversa} />
                      )}
                    </div>
                  </div>

                  {/* Onde usar no app (quando CLI detectado + MCP instalado) */}
                  {cli && cli.detectado && cli.mcp && (
                    <div className="cfg-ag-grupo">
                      <div className="cfg-ag-grupo-titulo">Onde usar no app</div>
                      <div className="usos">
                        {([
                          ["terminal", "Terminal", "Aparece no botão de terminal"],
                          ["executor", "Executor", "O atelier pode chamá-lo sem terminal"],
                          ["prompt", "Prompt", "Aparece no /prompt do editor"],
                          ["comando", "Comando", "Recebe os comandos do app (botão do agente na barra de título)"],
                        ] as const).map(([k, nome, dica]) => (
                          <label key={k} title={dica} className={cli[k] ? "ligado" : ""}>
                            <input
                              type="checkbox"
                              checked={cli[k]}
                              disabled={k !== "terminal" && !cli.exec.trim()}
                              onChange={(e) => usar(a.id, { [k]: e.target.checked })}
                            />
                            {nome}
                          </label>
                        ))}
                      </div>
                    </div>
                  )}

                  {/* Detalhes técnicos (fechado por padrão) */}
                  <div className="cfg-ag-tecnico-wrap">
                    <button
                      type="button"
                      className="cfg-ag-tecnico-btn"
                      aria-expanded={tecAberto}
                      onClick={() => setTecnicosAberto((t) => ({ ...t, [a.id]: !t[a.id] }))}
                    >
                      <ChevronRight size={14} className={tecAberto ? "aberta" : ""} />
                      <span>Detalhes técnicos</span>
                    </button>

                    {tecAberto && (
                      <div className="cfg-ag-tecnico">
                        <div className="cfg-ag-tec-bloco">
                          <span className="cfg-ag-tec-rotulo">Arquivos de configuração</span>
                          <code className="cfg-ag-tec-codigo">
                            {a.arquivos.join("  ·  ")}
                            {a.via_cli ? "  (via claude mcp)" : ""}
                          </code>
                          {hook && (
                            <code className="cfg-ag-tec-codigo">Hook: {hook.arquivo}</code>
                          )}
                        </div>

                        {cli && (
                          <div className="cfg-ag-tec-bloco">
                            <span className="cfg-ag-tec-rotulo">Executável</span>
                            <div className="cfg-acoes">
                              <code className="cfg-ag-tec-codigo">
                                {cli.detectado ? (cli.executavel ?? a.id) : "linha de comando não encontrada"}
                              </code>
                              {cli.detectado && (
                                <button
                                  type="button"
                                  className="btn"
                                  onClick={() => testar(a.id)}
                                  disabled={teste === "testando"}
                                >
                                  {teste === "testando" ? "Testando…" : "Testar"}
                                </button>
                              )}
                              {teste && teste !== "testando" && (
                                <span
                                  className={`tag cor-${teste.ok ? "green" : "red"}`}
                                  title={teste.erro ?? ""}
                                >
                                  {teste.ok ? `ok ${teste.versao ?? ""}`.trim() : "falhou"}
                                </span>
                              )}
                            </div>
                          </div>
                        )}

                        {cli && (
                          <div className="cfg-ag-tec-bloco">
                            <span className="cfg-ag-tec-rotulo">
                              Execução sem terminal (Executor e Prompt)
                            </span>
                            <span className="cfg-ag-con-det">
                              Argumentos de <code>{cli.executavel?.split(/[\\/]/).pop() ?? a.id}</code>.{" "}
                              <code>{"{prompt}"}</code> vira o pedido; sem ele, o pedido vai pela entrada padrão.
                            </span>
                            <input
                              className="campo mono"
                              defaultValue={cli.exec}
                              placeholder={cli.exec_padrao || "sem modo não interativo conhecido"}
                              onBlur={(e) => {
                                const v = e.target.value.trim();
                                if (v !== cli.exec) usar(a.id, { exec: v || null });
                              }}
                            />
                          </div>
                        )}

                        {a.nota && <div className="agente-nota">{a.nota}</div>}
                        {!a.automatico && (
                          <div className="agente-nota">Cole este trecho no arquivo de configuração acima:</div>
                        )}

                        <div className="cfg-ag-tec-bloco">
                          <div className="cfg-ag-tec-topo">
                            <span className="cfg-ag-tec-rotulo">Trecho de configuração</span>
                            <button
                              type="button"
                              className="btn cfg-ag-btn-mini"
                              onClick={() => navigator.clipboard.writeText(a.trecho).then(() => avisar("Copiado."))}
                            >
                              <Copy size={12} /> Copiar
                            </button>
                          </div>
                          <pre className="trecho">{a.trecho}</pre>
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>

      {escondidos > 0 && (
        <div className="cfg-ag-rodape">
          <button type="button" className="cfg-ag-mais" onClick={() => setVerTodos((v) => !v)}>
            {verTodos
              ? "Esconder agentes não encontrados nesta máquina"
              : `Mostrar outros ${escondidos} agentes não encontrados nesta máquina`}
          </button>
        </div>
      )}
    </div>
  );
}

export function SecaoAgentes({
  aba,
  aoMudarAba,
  aoFechar,
}: {
  aba: AbaAgentes;
  aoMudarAba: (a: AbaAgentes) => void;
  aoFechar: () => void;
}) {
  return (
    <>
      <AbasConfig
        ativa={aba}
        aoMudar={aoMudarAba}
        abas={[
          { id: "clis", rotulo: "Agentes", icone: <Plug size={14} /> },
          { id: "mcps", rotulo: "Servidores MCP externos", icone: <Waypoints size={14} /> },
        ]}
      />

      {aba === "clis" ? (
        <SecaoListaAgentes />
      ) : (
        <BlocoConfig
          titulo="Servidores MCP externos"
          descricao="Servidores MCP de terceiros configurados em cada agente desta máquina e autenticação OAuth / token."
          alvo="Servidores MCP externos"
        >
          <div className="cfg-embutido">
            <McpsAgentes aoFechar={aoFechar} />
          </div>
        </BlocoConfig>
      )}
    </>
  );
}
