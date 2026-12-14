// Configurações → Conversa: o agente padrão (a conversa nova nasce com ele) e a situação de cada agente, com o
// botão de baixar o adaptador quando falta.
import { useEffect, useState } from "react";
import { Download, Loader2 } from "lucide-react";
import type { Preferencias } from "../../api";
import { avisar, falhou } from "../../ui";
import { AGENTES, IDS, nomeDo, Selo } from "./agentes";
import { apiConversa } from "./Conversa";

type Situacao = Awaited<ReturnType<typeof apiConversa.agentes>>;

export function SecaoConversa({ prefs, mudar }: { prefs: Preferencias; mudar: (d: Partial<Preferencias>) => void }) {
  const [situacao, setSituacao] = useState<Situacao | null>(null);
  const [baixando, setBaixando] = useState<string | null>(null);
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
                {!situacao ? "vendo se está pronto…" : s?.pronto ? "Pronto." : s?.falta ?? ""}
                {s?.preparavel && (
                  <button className="btn" style={{ marginLeft: 8 }} disabled={baixando != null} onClick={(e) => { e.preventDefault(); baixar(id); }}>
                    {baixando === id ? <><Loader2 size={13} className="girando" /> baixando…</> : <><Download size={13} /> Baixar agora</>}
                  </button>
                )}
              </small>
            </label>
          );
        })}
      </div>
    </>
  );
}
