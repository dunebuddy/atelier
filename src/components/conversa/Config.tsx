// Configurações → Conversa: o agente padrão (a conversa nova nasce com ele) e a situação de cada agente, com o
// botão de baixar o adaptador quando falta. `LinhaConversa` é a mesma situação dentro de Integrações.
import { useEffect, useState } from "react";
import { Download, Loader2 } from "lucide-react";
import type { Preferencias } from "../../api";
import { avisar, falhou, guardar, ler } from "../../ui";
import { AGENTES, AgenteId, IDS, nomeDo, Selo } from "./agentes";
import { apiConversa, LINHAS_PADRAO } from "./Conversa";
import { Seletor } from "../Seletor";

type Situacao = Awaited<ReturnType<typeof apiConversa.agentes>>;

export function SecaoConversa({ prefs, mudar }: { prefs: Preferencias; mudar: (d: Partial<Preferencias>) => void }) {
  const [situacao, setSituacao] = useState<Situacao | null>(null);
  const [baixando, setBaixando] = useState<string | null>(null);
  const [linhas, setLinhas] = useState(() => ler<number>("conversa.linhas", LINHAS_PADRAO));
  useEffect(() => { apiConversa.agentes().then(setSituacao).catch(() => setSituacao([])); }, []);
  const baixar = async (id: string) => {
    setBaixando(id);
    try { setSituacao(await apiConversa.preparar(id)); avisar(`${nomeDo(id)} pronto para conversar.`); } catch (e) { falhou(e); }
    setBaixando(null);
  };
  return (
    <>
      <h3>Conversa</h3>
      <p className="dica">
        O chat com os agentes (o botão de conversa na barra do painel, ou Chat no menu do terminal). A conversa nova
        nasce com o agente padrão; dentro dela dá para trocar de agente a qualquer hora, levando a conversa inteira.
      </p>
      <h4>Agente padrão</h4>
      <div className="inicio-bancada">
        {IDS.map((id) => {
          const s = situacao?.find((x) => x.id === id);
          return (
            <label key={id} className={prefs.conversa_agente === id ? "ligado" : ""}>
              <input type="radio" checked={prefs.conversa_agente === id} onChange={() => mudar({ conversa_agente: id })} />
              <strong style={{ display: "inline-flex", alignItems: "center", gap: 8 }}><Selo agente={id} tamanho={18} /> {AGENTES[id].nome}</strong>
              <small>
                {!situacao ? "vendo se está pronto…" : s?.desatualizado ? `Adaptador antigo (${s.versao ?? "sem versão"}; o atual é ${s.esperada}).` : s?.pronto ? "Pronto." : s?.falta ?? ""}
                {s?.preparavel && (
                  <button className="btn" style={{ marginLeft: 8 }} disabled={baixando != null} onClick={(e) => { e.preventDefault(); baixar(id); }}>
                    {baixando === id ? <><Loader2 size={13} className="girando" /> baixando…</> : <><Download size={13} /> {s.desatualizado ? "Atualizar" : "Baixar agora"}</>}
                  </button>
                )}
              </small>
            </label>
          );
        })}
      </div>
      <h4>Caixa de mensagem</h4>
      <p className="dica">A caixa cresce com o texto (digitando ou ditando) até este tamanho; passou disso, rola.</p>
      <label className="ditado-tempo">
        Cresce até
        <Seletor className="campo" value={linhas} aoMudar={(v) => { const n = Number(v); setLinhas(n); guardar("conversa.linhas", n); }}>
          {[5, 10, 15, 20, 30, 40].map((n) => <option key={n} value={n}>{n} linhas{n === LINHAS_PADRAO ? " (padrão)" : ""}</option>)}
        </Seletor>
      </label>
    </>
  );
}

/** O id do agente da conversa para cada integração (os nomes das duas listas não batem). */
export const CONVERSA_DA_INTEGRACAO: Record<string, AgenteId> = {
  "claude-code": "claude", codex: "codex", "gemini-cli": "gemini", antigravity: "antigravity",
  opencode: "opencode", kiro: "kiro", "copilot-cli": "copilot", pi: "pi",
};

/** Em Integrações: se o agente está pronto para a conversa (o chat do atelier), com o botão de baixar ou
 * atualizar o adaptador ACP dele. */
export function LinhaConversa({ integracao, situacao, aoMudar }: { integracao: string; situacao: Situacao | null; aoMudar: (s: Situacao) => void }) {
  const [baixando, setBaixando] = useState(false);
  const id = CONVERSA_DA_INTEGRACAO[integracao];
  if (!id) return null;
  const s = situacao?.find((x) => x.id === id);
  if (!s || !s.instalado) return null;
  const baixar = async () => {
    setBaixando(true);
    try { aoMudar(await apiConversa.preparar(id)); avisar(`${nomeDo(id)} pronto para conversar.`); } catch (e) { falhou(e); }
    setBaixando(false);
  };
  const texto = s.desatualizado
    ? `adaptador ACP antigo (${s.versao ?? "sem versão"}; o atual é ${s.esperada})`
    : s.pronto ? (s.adaptador ? `pronta (adaptador ACP ${s.versao ?? ""})` : "pronta (fala ACP direto)") : s.falta ?? "";
  return (
    <div className="agente-uso">
      <span className="agente-cli"><Selo agente={id} tamanho={14} /> Conversa:</span>
      <span className={`tag cor-${s.pronto && !s.desatualizado ? "green" : "orange"}`}>{s.desatualizado ? "antigo" : s.pronto ? "pronta" : "falta"}</span>
      <span className="dica-inline">{texto}</span>
      {s.preparavel && (
        <button className="btn" disabled={baixando} onClick={baixar}>
          {baixando ? <><Loader2 size={13} className="girando" /> baixando…</> : <><Download size={13} /> {s.desatualizado ? "Atualizar adaptador" : "Instalar adaptador"}</>}
        </button>
      )}
    </div>
  );
}
