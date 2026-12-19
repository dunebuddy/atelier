// Configurações → Conversa: agente padrão (dropdown escalável) e altura da caixa de mensagem.
// `LinhaConversa` exibe e gerencia a conexão de Conversa (adaptador ACP / login) dentro de Agentes & MCPs.
import { useEffect, useState } from "react";
import { ArrowRight, Download, KeyRound, Loader2 } from "lucide-react";
import type { Preferencias } from "../../api";
import { avisar, falhou, guardar, ler } from "../../ui";
import { AGENTES, AgenteId, IDS, nomeDo, Selo } from "./agentes";
import { abrirLoginAgente, apiConversa, LINHAS_PADRAO } from "./Conversa";
import { Seletor } from "../Seletor";
import { BlocoConfig, LinhaConfig } from "../config/Estrutura";
import type { SecaoConfig } from "../config/mapaConfig";

type Situacao = Awaited<ReturnType<typeof apiConversa.agentes>>;

export function SecaoConversa({
  prefs,
  mudar,
  aoIrParaSecao,
}: {
  prefs: Preferencias;
  mudar: (d: Partial<Preferencias>) => void;
  aoIrParaSecao?: (s: SecaoConfig) => void;
}) {
  const [situacao, setSituacao] = useState<Situacao | null>(null);
  const [linhas, setLinhas] = useState(() => ler<number>("conversa.linhas", LINHAS_PADRAO));

  useEffect(() => {
    apiConversa.agentes().then(setSituacao).catch(() => setSituacao([]));
  }, []);

  const atual = situacao?.find((x) => x.id === prefs.conversa_agente);

  const irParaAgentes = () => {
    if (aoIrParaSecao) {
      aoIrParaSecao("agentes");
    } else {
      window.dispatchEvent(new CustomEvent("atelier:config", { detail: "agentes" }));
    }
  };

  return (
    <>
      <BlocoConfig
        titulo="Agente padrão"
        descricao="Define qual agente inicia conversas novas. Dentro da conversa você pode trocar de agente a qualquer hora."
        alvo="Agente padrão"
      >
        <div className="cfg-conversa-agente">
          <Seletor
            className="campo"
            style={{ width: 340 }}
            value={prefs.conversa_agente}
            aria-label="Agente padrão da conversa"
            aoMudar={(id) => mudar({ conversa_agente: id })}
            opcoes={IDS.map((id) => {
              const s = situacao?.find((x) => x.id === id);
              const pronto = s?.pronto === true;
              return {
                valor: id,
                rotulo: AGENTES[id].nome,
                esquerda: <Selo agente={id} tamanho={15} />,
                direita:
                  situacao == null ? undefined : (
                    <span className={`cfg-agente-status ${pronto ? "pronto" : "pendente"}`}>
                      <i aria-hidden="true" />
                      {pronto ? "Pronto" : "Não configurado"}
                    </span>
                  ),
              };
            })}
          />

          {situacao && atual && !atual.pronto && (
            <span className="cfg-conversa-aviso">
              Este agente ainda não está pronto nesta máquina.
            </span>
          )}
        </div>

        <div>
          <button type="button" className="cfg-atalho-secao" onClick={irParaAgentes}>
            <span>Configurar ou instalar agentes em Agentes &amp; MCPs</span>
            <ArrowRight size={13} />
          </button>
        </div>
      </BlocoConfig>

      <BlocoConfig alvo="Caixa de mensagem" semPreenchimento>
        <LinhaConfig
          rotulo="Caixa de mensagem"
          descricao="Quantas linhas a caixa cresce com o texto (digitando ou ditando) antes de rolar."
          alvo="Caixa de mensagem"
        >
          <Seletor
            className="campo"
            style={{ width: 170 }}
            value={linhas}
            aria-label="Altura máxima da caixa de mensagem"
            aoMudar={(v) => {
              const n = Number(v);
              setLinhas(n);
              guardar("conversa.linhas", n);
            }}
          >
            {[5, 10, 15, 20, 30, 40].map((n) => (
              <option key={n} value={n}>
                {n} linhas{n === LINHAS_PADRAO ? " (padrão)" : ""}
              </option>
            ))}
          </Seletor>
        </LinhaConfig>
      </BlocoConfig>
    </>
  );
}

/** O id do agente da conversa para cada integração (os nomes das duas listas não batem). */
export const CONVERSA_DA_INTEGRACAO: Record<string, AgenteId> = {
  "claude-code": "claude",
  codex: "codex",
  "gemini-cli": "gemini",
  antigravity: "antigravity",
  opencode: "opencode",
  kiro: "kiro",
  "copilot-cli": "copilot",
  pi: "pi",
};

/** Em Agentes & MCPs: status da conversa (ACP / adaptador / login) para um agente específico. */
export function LinhaConversa({
  integracao,
  situacao,
  aoMudar,
}: {
  integracao: string;
  situacao: Situacao | null;
  aoMudar: (s: Situacao) => void;
}) {
  const [baixando, setBaixando] = useState(false);
  const id = CONVERSA_DA_INTEGRACAO[integracao];
  if (!id) return null;

  const s = situacao?.find((x) => x.id === id);

  const baixar = async () => {
    setBaixando(true);
    try {
      aoMudar(await apiConversa.preparar(id));
      avisar(`${nomeDo(id)} pronto para conversar.`);
    } catch (e) {
      falhou(e);
    } finally {
      setBaixando(false);
    }
  };

  if (!situacao) {
    return (
      <div className="cfg-ag-con-linha">
        <div className="cfg-ag-con-info">
          <span className="cfg-ag-con-nome">Conversa no atelier</span>
          <span className="cfg-ag-con-det">Verificando adaptador…</span>
        </div>
      </div>
    );
  }

  if (!s) return null;

  const precisaLogin = s.acao === "login" || !!s.precisa_login;
  const cor = !s.instalado
    ? "gray"
    : precisaLogin
      ? "orange"
      : s.desatualizado
        ? "yellow"
        : s.pronto
          ? "green"
          : "orange";

  const rotulo = !s.instalado
    ? "CLI ausente"
    : precisaLogin
      ? "Falta login"
      : s.desatualizado
        ? "Atualizar adaptador"
        : s.pronto
          ? "Pronta"
          : "Falta adaptador";

  const detalhe = !s.instalado
    ? (s.falta ?? "Instale o CLI do agente para usar no chat do atelier.")
    : precisaLogin
      ? (s.falta ?? "Entre na sua conta para liberar a conversa.")
      : s.desatualizado
        ? `Adaptador ACP antigo (${s.versao ?? "sem versão"}; esperado ${s.esperada}).`
        : s.pronto
          ? (s.adaptador ? `Adaptador ACP ${s.versao ?? ""}`.trim() : "Fala ACP direto")
          : (s.falta ?? "Instale o adaptador ACP para conversar pelo atelier.");

  return (
    <div className="cfg-ag-con-linha">
      <div className="cfg-ag-con-info">
        <div className="cfg-ag-con-topo">
          <span className="cfg-ag-con-nome">Conversa no atelier</span>
          <span className={`tag cor-${cor}`}>{rotulo}</span>
        </div>
        <span className="cfg-ag-con-det">{detalhe}</span>
      </div>
      <div className="cfg-ag-con-acoes">
        {precisaLogin && (
          <button type="button" className="btn primario" onClick={() => abrirLoginAgente(id)}>
            <KeyRound size={13} /> Entrar
          </button>
        )}
        {s.instalado && s.preparavel && (
          <button type="button" className={`btn${!s.pronto ? " primario" : ""}`} disabled={baixando} onClick={baixar}>
            {baixando ? (
              <><Loader2 size={13} className="girando" /> Baixando…</>
            ) : (
              <><Download size={13} /> {s.desatualizado ? "Atualizar" : "Instalar"}</>
            )}
          </button>
        )}
      </div>
    </div>
  );
}
