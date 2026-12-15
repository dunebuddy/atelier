// O que os agentes não souberam fazer pelo atelier (`nao_consigo`). Cada pedido pode virar issue no GitHub do atelier,
// que é público: o texto passa pelo usuário antes de sair da máquina.
import { useCallback, useEffect, useState } from "react";
import { FolderOpen, Send, X } from "lucide-react";
import { api } from "../api";
import { abrir, avisar, falhou } from "../ui";

/** `- [ ] 2026-12-15T14:20 · Claude Code: pedido — motivo` */
function separar(linha: string) {
  const m = linha.match(/^- \[ \] (\S+)(?: (\d\d:\d\d))? · ([^:]*): (.*)$/);
  const [pedido, ...motivo] = (m?.[4] ?? linha.slice(6)).split(" — ");
  return { quando: m ? `${m[1].replace("T", " ")}${m[2] ? " " + m[2] : ""}` : "", agente: m?.[3] ?? "", pedido, motivo: motivo.join(" — ") };
}

export function PedidosDosAgentes() {
  const [dados, setDados] = useState<{ arquivo: string; itens: string[] } | null>(null);
  const [sel, setSel] = useState<string | null>(null);
  const [titulo, setTitulo] = useState("");
  const [corpo, setCorpo] = useState("");
  const [indo, setIndo] = useState(false);

  const escolher = useCallback((linha: string | undefined) => {
    setSel(linha ?? null);
    if (!linha) return;
    const p = separar(linha);
    const curto = p.pedido.length > 90 ? p.pedido.slice(0, 88).replace(/\s+\S*$/, "") + "…" : p.pedido;
    setTitulo(curto.charAt(0).toUpperCase() + curto.slice(1));
    setCorpo(`**O pedido**\n\n${p.pedido}${p.motivo ? `\n\n**O que faltou**\n\n${p.motivo}` : ""}`);
  }, []);
  const carregar = useCallback(() => api.pedidos().then((r) => { setDados(r); escolher(r.itens[0]); }).catch(falhou), [escolher]);
  useEffect(() => {
    window.addEventListener("atelier:pedidos", carregar);
    return () => window.removeEventListener("atelier:pedidos", carregar);
  }, [carregar]);
  const aberto = dados != null;
  useEffect(() => {
    if (!aberto) return;
    const f = (e: KeyboardEvent) => { if (e.key === "Escape" && !indo) setDados(null); };
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [aberto, indo]);
  if (!dados) return null;

  const enviar = async () => {
    if (!sel) return;
    setIndo(true);
    try {
      const r = await api.pedidoViraIssue({ linha: sel, titulo, corpo });
      avisar(`Issue criada: ${r.url}${r.marcado ? "" : " (não consegui marcar o pedido no arquivo)"}`);
      if (r.url) abrir({ v: "site", url: r.url }, true);
      setDados(null);
    } catch (e) { falhou(e); } finally { setIndo(false); }
  };
  const verArquivo = () => {
    const a = dados.arquivo;
    abrir({ v: "arquivos", raiz: a.slice(0, Math.max(a.lastIndexOf("\\"), a.lastIndexOf("/"))), arquivo: a, titulo: "Pedidos ao atelier" }, true);
    setDados(null);
  };
  return (
    <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && !indo && setDados(null)}>
      <div className="modal historico" role="dialog" aria-label="Pedidos dos agentes">
        <nav className="config-nav">
          <div className="config-nav-titulo">Pedidos em aberto</div>
          {dados.itens.map((l, i) => {
            const p = separar(l);
            return (
              <button key={i} className={sel === l ? "ativo" : ""} disabled={indo} onClick={() => escolher(l)}>
                <span className="hv-rotulo pedido-rotulo">{p.pedido}</span>
                <span className="hv-autor">{p.agente} · {p.quando}</span>
              </button>
            );
          })}
        </nav>
        <section className="config-corpo pedido-corpo">
          <button className="btn-icone fechar" onClick={() => setDados(null)} disabled={indo} title="Fechar (Esc)"><X size={17} /></button>
          <h3>O que os agentes não souberam fazer</h3>
          {sel ? (
            <>
              <p className="dica pedido-aviso">
                O GitHub do atelier é <strong>público</strong>. Leia e tire nomes, endereços e tudo que for da empresa antes de enviar.
              </p>
              <label>Título<input className="campo" value={titulo} disabled={indo} onChange={(e) => setTitulo(e.target.value)} /></label>
              <label>Descrição<textarea className="campo" rows={11} value={corpo} disabled={indo} onChange={(e) => setCorpo(e.target.value)} /></label>
            </>
          ) : <p className="dica">Nenhum pedido em aberto.</p>}
          <div className="pedido-acoes">
            <button className="btn" onClick={verArquivo} disabled={indo}><FolderOpen size={14} /> Ver o arquivo</button>
            {sel && <button className="btn primario" onClick={enviar} disabled={indo || !titulo.trim() || !corpo.trim()}><Send size={14} /> {indo ? "Enviando…" : "Criar a issue no GitHub"}</button>}
          </div>
        </section>
      </div>
    </div>
  );
}
