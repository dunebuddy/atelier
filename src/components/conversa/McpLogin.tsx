// O cartão "Entrar no MCP x": o login de um servidor MCP pedido dentro da conversa. Os estados vêm do núcleo
// (conversa/mcp_login.rs); aqui só se mostra, se abre o navegador e se responde pelos botões.
import { useEffect, useRef } from "react";
import { Check, Copy, ExternalLink, KeyRound, LoaderCircle, RotateCw, TriangleAlert, X } from "lucide-react";
import { abrirNoNavegador } from "../../api";
import { avisar, falhou } from "../../ui";

export interface EvMcpLogin {
  servidor?: string;
  estado?: "precisa" | "abrindo" | "pronto" | "esperando" | "conferindo" | "conectado" | "terminou" | "falhou" | "recusado" | "cancelado" | "venceu";
  url?: string;
  detalhes?: string;
  venceu_antes?: boolean;
}

const dominio = (url?: string) => {
  try { return url ? new URL(url).host : ""; } catch { return ""; }
};

export function McpLogin({ e, i, mandar, reiniciar }: {
  e: EvMcpLogin; i: number; mandar: (d: Record<string, unknown>) => void; reiniciar: () => void;
}) {
  const agir = (acao: string) => mandar({ op: "mcp_login", evento: i, acao });
  const abrir = () => {
    if (!e.url || !/^https?:\/\//i.test(e.url)) return;
    abrirNoNavegador(e.url);
  };
  // quem clicou em "Entrar" antes de haver endereço vê o navegador abrir assim que ele chega (só nesta janela)
  const pediu = useRef(false);
  useEffect(() => {
    if (e.estado !== "pronto" || !e.url || !pediu.current) return;
    pediu.current = false;
    abrir();
    agir("abrir");
  }, [e.estado, e.url]); // eslint-disable-line react-hooks/exhaustive-deps

  const nome = e.servidor ?? "";
  const titulo = (icone: React.ReactNode, texto: React.ReactNode) => <div className="cv-cartao-titulo">{icone} <span>{texto}</span></div>;
  const botao = (rotulo: string, f: () => void, icone?: React.ReactNode, forte = false) => (
    <button className={forte ? "cv-botao" : "cv-aviso-botao"} onClick={f}>{icone} {rotulo}</button>
  );
  const entrarDeNovo = () => { pediu.current = true; agir("entrar"); };
  const detalhes = e.detalhes && <details><summary>detalhes</summary><pre>{e.detalhes}</pre></details>;
  const chave = <KeyRound size={14} />;
  const girando = <LoaderCircle size={14} className="girando" />;

  let corpo: React.ReactNode;
  switch (e.estado) {
    case "precisa":
      corpo = (<>
        {titulo(chave, e.venceu_antes ? <>O login do MCP <b>{nome}</b> venceu</> : <>Entrar no MCP <b>{nome}</b></>)}
        <div className="cv-fraco">O agente está sem as ferramentas dele até você entrar.</div>
        <div className="cv-permissao-botoes">{botao("Entrar", entrarDeNovo, <ExternalLink size={13} />, true)}{botao("Agora não", () => agir("recusar"))}</div>
      </>);
      break;
    case "abrindo":
      corpo = titulo(girando, <>Abrindo o login do MCP <b>{nome}</b>…</>);
      break;
    case "pronto":
      corpo = (<>
        {titulo(chave, <>Entrar no MCP <b>{nome}</b> <span className="cv-fraco">({dominio(e.url)})</span></>)}
        <div className="cv-fraco cv-form-url">{e.url}</div>
        <div className="cv-permissao-botoes">
          {botao("Entrar", () => { abrir(); agir("abrir"); }, <ExternalLink size={13} />, true)}
          {botao("Agora não", () => agir("recusar"))}
        </div>
      </>);
      break;
    case "esperando":
      corpo = (<>
        {titulo(girando, <>Autorize o MCP <b>{nome}</b> no navegador <span className="cv-fraco">({dominio(e.url)})</span></>)}
        <div className="cv-fraco">Este cartão se resolve sozinho quando o login terminar.</div>
        <div className="cv-permissao-botoes">
          {botao("Abrir de novo", abrir, <ExternalLink size={12} />)}
          {botao("Copiar endereço", () => { navigator.clipboard.writeText(e.url ?? "").then(() => avisar("Copiado.")).catch(falhou); }, <Copy size={12} />)}
        </div>
      </>);
      break;
    case "conferindo":
      corpo = titulo(girando, <>Conferindo o login no MCP <b>{nome}</b>…</>);
      break;
    case "conectado":
      corpo = titulo(<Check size={14} />, <>Conectado ao MCP <b>{nome}</b></>);
      break;
    case "terminou":
      corpo = (<>
        {titulo(<Check size={14} />, <>O login no MCP <b>{nome}</b> terminou</>)}
        <div className="cv-fraco">Se as ferramentas dele não aparecerem, reinicie a sessão.</div>
        <div className="cv-permissao-botoes">{botao("Reiniciar sessão", reiniciar, <RotateCw size={12} />)}</div>
      </>);
      break;
    case "recusado":
    case "cancelado":
      corpo = (<>
        {titulo(<X size={14} />, <>MCP <b>{nome}</b>: {e.estado === "recusado" ? "você deixou para depois" : "login cancelado"}</>)}
        {detalhes}
        <div className="cv-permissao-botoes">{botao("Entrar", entrarDeNovo, <ExternalLink size={12} />)}</div>
      </>);
      break;
    default:
      corpo = (<>
        {titulo(<TriangleAlert size={14} />, e.estado === "venceu" ? <>O pedido de login do MCP <b>{nome}</b> venceu</> : <>O login no MCP <b>{nome}</b> não deu certo</>)}
        {detalhes}
        <div className="cv-permissao-botoes">{botao("Tentar de novo", entrarDeNovo, <RotateCw size={12} />)}</div>
      </>);
  }
  const tom = e.estado === "conectado" || e.estado === "terminou" ? " ok" : e.estado === "falhou" || e.estado === "venceu" ? " ruim" : "";
  return <div className={`cv-cartao cv-login-mcp${tom}`}>{corpo}</div>;
}
