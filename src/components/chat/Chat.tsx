// O chat dos agentes (docs/conversa/CHAT.md): os canais, as mensagens e quem está em cada um. O núcleo é o dono de tudo;
// a tela desenha o que chega (estado.ts) e manda o que o Paulo faz.
import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { canalVisto } from "../../notificacoes";
import { falhou, guardar, ler } from "../../ui";
import { VisivelContext } from "../../visivel";
import { Cabecalho } from "./Cabecalho";
import { Convidar } from "./Convidar";
import { Encerrar } from "./Encerrar";
import { Escrever } from "./Escrever";
import { apiChat, estaVendo, jaFoi, useChat } from "./estado";
import { Ficha } from "./Ficha";
import { Fio } from "./Fio";
import { ListaCanais } from "./ListaCanais";
import { Membros } from "./Membros";
import { NovoCanal } from "./NovoCanal";
import { conectado } from "./tipos";
// nesta ordem: o chat.css ajusta o que vem do conversa.css
import "../conversa/conversa.css";
import "./chat.css";

/** Cada coluna some quando a janela não dá para ela. */
export function Chat({ visivel }: { visivel: boolean }) {
  const ligacao = useChat((e) => e.ligacao), workspace = useChat((e) => e.workspace), ir = useChat((e) => e.ir);
  const canais = useChat((e) => e.canais), agentes = useChat((e) => e.agentes);
  const naTela = useContext(VisivelContext) && visivel;
  const tela = useRef<HTMLDivElement>(null);
  const [largura, setLargura] = useState(1200);
  const [atual, setAtual] = useState<number | null>(() => ler("chat.canal", null));
  const [foco, setFoco] = useState<number | null>(null);
  const [pediuMembros, setPediuMembros] = useState<boolean | null>(null);
  const [listaPorCima, setListaPorCima] = useState(false);
  const [dialogo, setDialogo] = useState<"novo" | "convidar" | "encerrar" | null>(null);
  const [ficha, setFicha] = useState<{ id: string; ancora: HTMLElement } | null>(null);

  useLayoutEffect(() => {
    const el = tela.current;
    if (!el) return;
    const o = new ResizeObserver(() => el.clientWidth && setLargura(el.clientWidth));
    o.observe(el);
    return () => o.disconnect();
  }, []);

  const canal = canais.find((c) => c.id === atual) ?? canais[0];
  const abrir = (id: number, mensagem?: number) => {
    setAtual(id); setFoco(mensagem ?? null); setListaPorCima(false);
    guardar("chat.canal", id);
  };
  useEffect(() => {
    if (!ir || !naTela) return;
    abrir(ir.canal, ir.mensagem);
    jaFoi();
  }, [ir, naTela]);

  // o que está na frente do Paulo está lido
  const novas = !!canal && (canal.novas > 0 || !!canal.longa), id = canal?.id, ultima = canal?.ultima;
  useEffect(() => {
    if (!naTela || id === undefined) return;
    estaVendo(id);
    const f = () => {
      if (!document.hasFocus()) return;
      canalVisto(id);
      if (novas) apiChat.mexer(id, { acao: "lido" }).catch(falhou);
    };
    f();
    window.addEventListener("focus", f);
    return () => { estaVendo(null); window.removeEventListener("focus", f); };
  }, [naTela, novas, id, ultima]);

  const doWorkspace = useMemo(() => agentes.filter((a) => a.conversa != null && a.bancada.caminho === workspace), [agentes, workspace]);
  // no geral estão todos os do workspace, e quem já foi chamado lá
  const membros = useMemo(() => (!canal ? [] : canal.especie === "geral"
    ? agentes.filter((a) => (a.conversa != null && a.bancada.caminho === workspace) || ((a.conversa != null || a.situacao === "remota") && canal.membros.includes(a.id)))
    : agentes.filter((a) => canal.membros.includes(a.id))), [agentes, workspace, canal]);

  const cabeLista = largura >= 640, cabeMembros = largura >= 980;
  const comMembros = pediuMembros ?? cabeMembros;
  const verAgente = useRef((id: string, ancora: HTMLElement) => setFicha({ id, ancora })).current;
  const mexer = (d: Parameters<typeof apiChat.mexer>[1]) => { apiChat.mexer(canal.id, d).catch(falhou); };

  if (!canal) return <div className="cv-tela ch-tela" ref={tela}><p className="ch-vazio">{ligacao === "caiu" ? "Sem ligação com o atelier. Tentando de novo…" : "Abrindo o Swarm…"}</p></div>;

  const lista = <ListaCanais canais={canais} atual={canal.id} abrir={abrir} novo={() => setDialogo("novo")} />;
  const painel = (porCima: boolean) => (
    <Membros key={canal.id} canal={canal} membros={membros} verAgente={verAgente} convidar={() => setDialogo("convidar")} fechar={porCima ? () => setPediuMembros(false) : undefined} />
  );
  return (
    <div className="cv-tela ch-tela" ref={tela} onKeyDown={(e) => {
      // Alt+↑ e Alt+↓ passam de canal, na ordem da lista
      if (dialogo || !e.altKey || e.ctrlKey || (e.key !== "ArrowUp" && e.key !== "ArrowDown")) return;
      e.preventDefault();
      abrir(canais[(canais.indexOf(canal) + (e.key === "ArrowDown" ? 1 : -1) + canais.length) % canais.length].id);
    }}>
      {cabeLista && lista}
      <div className="cv-meio">
        <main className="cv-chat">
          <Cabecalho canal={canal} lista={cabeLista} membros={{ aberto: comMembros, total: canal.especie === "geral" ? membros.filter(conectado).length : membros.length }}
            parar={() => mexer({ acao: "parar" })} encerrar={() => setDialogo("encerrar")} verMembros={() => setPediuMembros(!comMembros)} verLista={() => setListaPorCima(true)} />
          <Fio key={`${canal.id} ${!!canal.encerrado}`} canal={canal} membros={membros} foco={foco} verAgente={verAgente} />
          {ligacao === "caiu" && <p className="ch-caiu" role="status">Sem ligação com o atelier. Tentando de novo…</p>}
          {canal.encerrado
            ? <p className="ch-so-leitura">Canal encerrado. O histórico fica aqui, só para ler.</p>
            : <Escrever key={`escrever ${canal.id}`} canal={canal} membros={membros} />}
        </main>
        {comMembros && cabeMembros && painel(false)}
      </div>
      {((comMembros && !cabeMembros) || (listaPorCima && !cabeLista)) && (
        <div className="ch-cortina" onMouseDown={(e) => { if (e.target === e.currentTarget) { setPediuMembros(false); setListaPorCima(false); } }}>
          {listaPorCima && !cabeLista ? lista : painel(true)}
        </div>
      )}
      {ficha && (
        <Ficha key={ficha.id} id={ficha.id} ancora={ficha.ancora} fechar={() => setFicha(null)}
          tirar={canal.especie === "canal" && !canal.encerrado && canal.membros.includes(ficha.id) ? () => mexer({ acao: "tirar", quem: ficha.id }) : undefined} />
      )}
      {dialogo === "novo" && <NovoCanal agentes={doWorkspace} criado={abrir} fechar={() => setDialogo(null)} />}
      {dialogo === "convidar" && <Convidar canal={canal} agentes={doWorkspace} fechar={() => setDialogo(null)} />}
      {dialogo === "encerrar" && <Encerrar canal={canal} fechar={() => setDialogo(null)} />}
    </div>
  );
}
