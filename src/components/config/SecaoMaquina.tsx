// Configurações → Esta máquina: Sistema, Bancadas, Terminal e Sobre.
import { useEffect, useState } from "react";
import { Copy, ExternalLink, FileCode, FolderOpen, FolderPlus, Pencil, Plus, RefreshCw, X } from "lucide-react";
import { abrirNoNavegador, api, type Bancada, type Bancadas, type Preferencias } from "../../api";
import { avisar, falhou } from "../../ui";
import { FONTE_PADRAO, guardarFonteTerminal, instalada, lerFonteTerminal, pilhaDeFontes, SUGESTOES } from "../../fonteTerminal";
import { mudarPerguntarLink, perguntarLink } from "../../linkTerminal";
import { SecaoGeral } from "../Automacao";
import { Marca } from "../Marca";
import { Seletor } from "../Seletor";
import { BlocoConfig, LinhaConfig } from "./Estrutura";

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

export function SecaoBancadas({
  aoTrocar,
}: {
  aoTrocar: () => void;
}) {
  const [dados, setDados] = useState<Bancadas | null>(null);
  const [criando, setCriando] = useState(false);
  const [renomeando, setRenomeando] = useState<string | null>(null);
  const [nome, setNome] = useState("");
  const [local, setLocal] = useState("");
  const [localMexido, setLocalMexido] = useState(false);

  const carregar = () => api.bancadas().then(setDados).catch(falhou);
  useEffect(() => { carregar(); }, []);

  if (!dados) return null;
  const sep = dados.separador;
  const localSugerido = nome.trim() ? `${dados.sugestao}${sep}${slug(nome) || "bancada"}` : "";
  const localFinal = localMexido ? local : localSugerido;

  const ativar = async (b: Bancada) => {
    try {
      await api.ativarBancada(b.caminho);
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  const criar = async () => {
    if (!nome.trim() || !localFinal.trim()) return;
    try {
      await api.criarBancada({ nome: nome.trim(), caminho: localFinal.trim(), ativar: true });
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  const abrirExistente = async () => {
    const p = await escolherPasta(dados.sugestao);
    if (!p) return;
    try {
      await api.criarBancada({ nome: "", caminho: p, ativar: true });
      aoTrocar();
    } catch (e) {
      falhou(e);
    }
  };

  return (
    <>
      <BlocoConfig
        titulo="Nova bancada"
        descricao="Crie uma pasta limpa (só a visão Todos os documentos) ou abra uma pasta que já é bancada."
        alvo="Nova bancada"
        acoes={
          <>
            <button
              type="button"
              className={`btn${criando ? "" : " primario"}`}
              onClick={() => setCriando((v) => !v)}
            >
              <Plus size={14} /> {criando ? "Fechar" : "Nova bancada"}
            </button>
            <button type="button" className="btn" onClick={abrirExistente}>
              <FolderOpen size={14} /> Abrir pasta existente…
            </button>
          </>
        }
      >
        {criando && (
          <div className="nova-bancada">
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
            </label>
            <div className="cfg-acoes" style={{ marginTop: 2 }}>
              <button type="button" className="btn primario" onClick={criar} disabled={!nome.trim()}>
                <FolderPlus size={14} /> Criar e abrir
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => { setCriando(false); setNome(""); setLocal(""); setLocalMexido(false); }}
              >
                Cancelar
              </button>
            </div>
          </div>
        )}
      </BlocoConfig>

      <BlocoConfig
        titulo="Bancadas cadastradas"
        descricao="Cada bancada é uma pasta com tudo dentro: o banco (atelier.db) e as pastas dos itens. Para backup, copie a pasta."
        alvo="Bancadas"
      >
        <div className="bancadas-lista">
          {dados.bancadas.map((b) => {
            const ativa = dados.ativa?.caminho === b.caminho;
            return (
              <div key={b.caminho} className={`bancada-linha${ativa ? " ativa" : ""}`}>
                <div className="bancada-icone">{b.nome.slice(0, 1).toUpperCase()}</div>
                <div className="bancada-info">
                  {renomeando === b.caminho ? (
                    <input
                      className="campo"
                      autoFocus
                      defaultValue={b.nome}
                      onBlur={async (e) => {
                        setRenomeando(null);
                        if (e.target.value.trim() && e.target.value !== b.nome) {
                          await api.renomearBancada(b.caminho, e.target.value).catch(falhou);
                          carregar();
                        }
                      }}
                      onKeyDown={(e) => e.key === "Enter" && (e.target as HTMLInputElement).blur()}
                    />
                  ) : (
                    <div className="bancada-nome">
                      {b.nome} {ativa && <span className="selo">aberta</span>}
                    </div>
                  )}
                  <div className="bancada-caminho">{b.caminho}</div>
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
                      onClick={async () => { await api.removerBancada(b.caminho).catch(falhou); carregar(); }}
                    >
                      <X size={14} />
                    </button>
                  </>
                )}
              </div>
            );
          })}
        </div>
      </BlocoConfig>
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
