// Configurações → MCPs dos agentes: para cada agente instalado, os servidores MCP que ele usa, o estado e o login.
// A lista vem do comando do próprio agente; o token fica onde ele guarda, e o atelier não o lê.
import { useCallback, useEffect, useState } from "react";
import { Copy, ExternalLink, LoaderCircle, RefreshCw, SquareTerminal } from "lucide-react";
import { abrirNoNavegador, AgenteMcp, apiMcp, EntradaMcp, ServidorMcp } from "../api";
import { avisar, falhou } from "../ui";
import { abrirTerminal } from "./Terminal";

const ESTADOS: Record<ServidorMcp["estado"], { texto: string; cor: string }> = {
  conectado: { texto: "conectado", cor: "green" },
  precisa: { texto: "precisa entrar", cor: "yellow" },
  venceu: { texto: "venceu", cor: "orange" },
  falhou: { texto: "não respondeu", cor: "red" },
  sem_login: { texto: "não pede login", cor: "gray" },
  desligado: { texto: "desligado", cor: "gray" },
  nao_sei: { texto: "não sei", cor: "gray" },
};

/** Os logins começados nesta execução (agente e servidor → número), para a tela fechada e reaberta continuar de onde estava. */
const emAndamento = new Map<string, number>();

/** O que o terminal faz por quem só entra por lá. */
function instrucao(agente: string, nome: string): string {
  if (agente === "gemini") return `O terminal abre o Gemini já com /mcp auth ${nome}.`;
  if (agente === "antigravity") return "O terminal abre com /mcp: escolha o servidor e Authenticate (se o painel não abrir, digite /mcp).";
  return "Veja os MCP e entre por lá.";
}

export function McpsAgentes({ aoFechar }: { aoFechar: () => void }) {
  const [agentes, setAgentes] = useState<AgenteMcp[] | null>(null);
  const [vez, setVez] = useState(0);
  useEffect(() => { apiMcp.agentes().then(setAgentes).catch(falhou); }, []);
  return (
    <>
      <h3>MCPs dos agentes</h3>
      <p className="dica">
        Os servidores MCP que cada agente desta máquina usa. Para entrar num deles, o atelier pede ao próprio agente que abra o
        navegador: o token fica onde o agente guarda, e o atelier não o lê.
      </p>
      <div style={{ marginBottom: 12 }}>
        <button className="btn" onClick={() => setVez((v) => v + 1)}><RefreshCw size={14} /> Atualizar</button>
      </div>
      {!agentes && <p className="dica">Procurando agentes nesta máquina…</p>}
      {agentes?.length === 0 && <p className="dica">Nenhum agente instalado.</p>}
      {agentes?.map((a) => <Agente key={a.id} agente={a} vez={vez} aoFechar={aoFechar} />)}
    </>
  );
}

function Agente({ agente, vez, aoFechar }: { agente: AgenteMcp; vez: number; aoFechar: () => void }) {
  const [servidores, setServidores] = useState<ServidorMcp[] | null>(null);
  const [erro, setErro] = useState("");
  const [conferindo, setConferindo] = useState(agente.lista);
  const carregar = useCallback(async () => {
    if (!agente.lista) return;
    setConferindo(true);
    try {
      setServidores((await apiMcp.servidores(agente.id)).servidores ?? []);
      setErro("");
    } catch (e) {
      setErro(String((e as Error).message ?? e));
    } finally {
      setConferindo(false);
    }
  }, [agente.id, agente.lista]);
  useEffect(() => { carregar(); }, [carregar, vez]);

  const noTerminal = (nome: string) => {
    aoFechar();
    abrirTerminal(undefined, agente.id, nome ? `${agente.nome} · MCP ${nome}` : agente.nome, undefined, nome);
  };
  return (
    <section className="mcp-agente">
      <h4>{agente.nome}{conferindo && <span className="dica-inline"><LoaderCircle size={12} className="girando" /> conferindo…</span>}</h4>
      {erro && <p className="agente-nota erro">{erro}</p>}
      {!agente.lista && (
        <div className="agente mcp-linha">
          <div className="agente-info">
            <div>O atelier não sabe listar os MCP deste agente. Entre pelo terminal do agente.</div>
            <div className="dica-inline">{instrucao(agente.id, "")}</div>
          </div>
          <button className="btn" onClick={() => noTerminal("")}><SquareTerminal size={14} /> Abrir o terminal</button>
        </div>
      )}
      {servidores?.length === 0 && !erro && <p className="dica">Nenhum servidor MCP configurado.</p>}
      <div className="agentes">
        {servidores?.map((s) => <Servidor key={s.nome} agente={agente} s={s} aoEntrar={carregar} noTerminal={noTerminal} />)}
      </div>
    </section>
  );
}

function Servidor({ agente, s, aoEntrar, noTerminal }: {
  agente: AgenteMcp; s: ServidorMcp; aoEntrar: () => void; noTerminal: (nome: string) => void;
}) {
  const chave = `${agente.id} ${s.nome}`;
  const [id, setId] = useState<number | null>(() => emAndamento.get(chave) ?? null);
  const [entrada, setEntrada] = useState<EntradaMcp | null>(null);

  // acompanha o login até ele acabar
  useEffect(() => {
    if (id == null) return;
    let morto = false;
    let espera = 0;
    const ver = async () => {
      const e = await apiMcp.entrada(id).catch(() => null);
      if (morto) return;
      setEntrada(e);
      if (e && ["abrindo", "esperando", "conferindo"].includes(e.estado)) {
        espera = window.setTimeout(ver, 1000);
        return;
      }
      emAndamento.delete(chave);
      if (e?.estado === "conectado" || e?.estado === "terminou") {
        avisar(`Entrou no MCP ${s.nome}. Nas conversas do ${agente.nome} já abertas, use Reiniciar sessão.`);
        aoEntrar();
      }
    };
    ver();
    return () => { morto = true; window.clearTimeout(espera); };
  }, [id]); // eslint-disable-line react-hooks/exhaustive-deps

  const entrar = async () => {
    try {
      setEntrada({ estado: "abrindo" });
      const r = await apiMcp.entrar(agente.id, s.nome);
      emAndamento.set(chave, r.id);
      setId(r.id);
    } catch (e) {
      setEntrada(null);
      falhou(e);
    }
  };
  const andando = entrada && ["abrindo", "esperando", "conferindo"].includes(entrada.estado);
  const estado = ESTADOS[s.estado];
  const pede = s.estado !== "conectado";
  return (
    <div className="agente">
      <div className="mcp-linha">
        <div className="agente-info">
          <div className="workspace-nome">{s.nome} <span className={`tag cor-${estado.cor}`}>{estado.texto}</span></div>
          <div className="workspace-caminho">
            {s.dominio ?? "programa neste computador"}
            {s.desde && ` · conectado até ${s.desde.split("-").reverse().slice(0, 2).join("/")}`}
          </div>
          {s.detalhe && <div className="dica-inline">{s.detalhe}</div>}
          {s.entrar === "terminal" && <div className="dica-inline">Entre pelo terminal do agente. {instrucao(agente.id, s.nome)}</div>}
        </div>
        {pede && !andando && s.entrar === "app" && <button className="btn primario" onClick={entrar}><ExternalLink size={14} /> Entrar</button>}
        {s.entrar === "terminal" && <button className="btn" onClick={() => noTerminal(s.nome)}><SquareTerminal size={14} /> Entrar pelo terminal</button>}
      </div>
      {andando && (
        <div className="agente-detalhe mcp-entrando">
          <span className="agente-nota">
            <LoaderCircle size={13} className="girando" />{" "}
            {entrada.estado === "abrindo" ? "Abrindo o login…" : entrada.estado === "conferindo" ? "Conferindo…"
              : "Esperando você autorizar no navegador. Se ele não abriu, use Abrir de novo."}
          </span>
          {entrada.url && /^https?:\/\//i.test(entrada.url) && (
            <>
              <button className="btn" onClick={() => abrirNoNavegador(entrada.url!)}><ExternalLink size={13} /> Abrir de novo</button>
              <button className="btn" onClick={() => navigator.clipboard.writeText(entrada.url!).then(() => avisar("Copiado.")).catch(falhou)}>
                <Copy size={13} /> Copiar endereço
              </button>
            </>
          )}
          <button className="btn" onClick={() => { if (id != null) apiMcp.cancelar(id).then(() => { emAndamento.delete(chave); setId(null); setEntrada(null); }).catch(falhou); }}>Cancelar</button>
        </div>
      )}
      {(entrada?.estado === "falhou" || entrada?.estado === "venceu") && (
        <p className="agente-nota erro">
          {entrada.estado === "venceu" ? "O prazo para autorizar acabou." : `O login não deu certo${entrada.erro ? `: ${entrada.erro}` : "."}`}
        </p>
      )}
    </div>
  );
}
