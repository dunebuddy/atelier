// Configurações → Painel padrão: o jeito como nasce um workspace novo. Dá para montar aqui (painéis, abas, modos)
// ou arrumar o painel na tela e usar a ação "Usar este painel como o padrão" (Ctrl+Shift+P).
import { useEffect, useState } from "react";
import { ArrowDown, ArrowUp, Columns2, LayoutPanelLeft, Plus, Rows2, Star, Trash2, X } from "lucide-react";
import { api, BASE, Item, Preferencias, Visao } from "../api";
import * as M from "../painelPadrao";
import type { No, Modo } from "../painel";
import { dispararAtalho } from "../atalhos";
import { Popover, usePopover } from "./Popover";
import { Seletor } from "./Seletor";

interface Programas { shells: { id: string; nome: string }[]; agentes: { id: string; nome: string }[] }

export function SecaoPainelPadrao({ prefs, mudar }: { prefs: Preferencias; mudar: (d: Partial<Preferencias>) => void }) {
  const modelo = M.lerModelo(prefs.painel_padrao);
  const [programas, setProgramas] = useState<Programas>({ shells: [], agentes: [] });
  const [visoes, setVisoes] = useState<Visao[]>([]);
  useEffect(() => {
    fetch(`${BASE}/terminal/programas`).then((r) => r.json()).then(setProgramas).catch(() => {});
    api.visoes().then(setVisoes).catch(() => {});
  }, []);
  const gravar = (m: M.ModeloPainel | null) => mudar({ painel_padrao: M.escreverModelo(m) });
  const todos = [...programas.agentes, ...programas.shells];

  return (
    <>
      <h3>Painel padrão</h3>
      <p className="dica">
        Como nasce um workspace novo: quais painéis, como ficam arrumados e o que abre em cada um. Vale para todas as
        bancadas (visão vai pelo nome; o que não existir na bancada fica de fora). O jeito mais rápido: arrume o painel
        na tela como você gosta e use <b>Ctrl+Shift+P → Usar este painel como o padrão</b>.
      </p>
      <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginBottom: 16 }}>
        <button className="btn" onClick={() => dispararAtalho("painel-padrao")}><LayoutPanelLeft size={14} /> Usar o painel de agora</button>
        {!modelo && (
          <button className="btn" onClick={() => gravar(M.modeloInicial(programas.agentes[0]))}>
            <Plus size={14} /> Começar com o documento{programas.agentes[0] ? ` e o ${programas.agentes[0].nome}` : ""}
          </button>
        )}
        {modelo && <button className="btn" onClick={() => gravar(null)}><X size={14} /> Sem painel padrão</button>}
      </div>
      {!modelo ? (
        <p className="dica">Sem painel padrão: o workspace de um documento nasce só com o documento aberto.</p>
      ) : (
        <>
          <div className="pp-esboco">
            <NoModelo n={modelo.arranjo} modelo={modelo} gravar={gravar} visoes={visoes} programas={programas} todos={todos} />
          </div>
          <div style={{ display: "flex", gap: 8, marginTop: 10 }}>
            <button className="btn" onClick={() => gravar(M.bordaNoModelo(modelo, "dir"))}><Columns2 size={14} /> Coluna à direita</button>
            <button className="btn" onClick={() => gravar(M.bordaNoModelo(modelo, "baixo"))}><Rows2 size={14} /> Linha inteira embaixo</button>
          </div>
          <p className="dica" style={{ marginTop: 12 }}>
            Terminais e agentes nascem na pasta do workspace (a do documento, criada se ainda não existe). A estrela
            marca a aba que fica à frente em cada painel. Os tamanhos são os do painel de onde veio; depois de aberto,
            arraste as divisórias à vontade.
          </p>
        </>
      )}
    </>
  );
}

interface PropsNo {
  modelo: M.ModeloPainel;
  gravar: (m: M.ModeloPainel | null) => void;
  visoes: Visao[];
  programas: Programas;
  todos: { id: string; nome: string }[];
}

function NoModelo({ n, ...p }: PropsNo & { n: No }) {
  if ("g" in n) {
    const g = p.modelo.grupos.find((x) => x.id === n.g);
    return g ? <GrupoModeloCartao g={g} {...p} /> : null;
  }
  return (
    <div className={`ws-divisao ${n.d}`}>
      {n.f.map((f, i) => <div key={i} className="ws-fatia" style={{ flex: n.t[i] }}><NoModelo n={f} {...p} /></div>)}
    </div>
  );
}

const MODOS: [Modo, string][] = [["abas", "Abas"], ["tile", "Tile"], ["fita", "Fita"]];

function GrupoModeloCartao({ g, modelo, gravar, visoes, programas, todos }: PropsNo & { g: M.GrupoModelo }) {
  const numero = M.gruposEmOrdem(modelo).findIndex((x) => x.id === g.id);
  const mudarG = (f: (g: M.GrupoModelo) => M.GrupoModelo) => gravar(M.mudarGrupo(modelo, g.id, f));
  const tirar = (i: number) => mudarG((x) => ({ ...x, abas: x.abas.filter((_, k) => k !== i), ativa: x.ativa > i ? x.ativa - 1 : x.ativa === i ? 0 : x.ativa }));
  const trocar = (i: number, d: number) => mudarG((x) => {
    const j = i + d;
    if (j < 0 || j >= x.abas.length) return x;
    const abas = [...x.abas];
    [abas[i], abas[j]] = [abas[j], abas[i]];
    return { ...x, abas, ativa: x.ativa === i ? j : x.ativa === j ? i : x.ativa };
  });
  return (
    <div className={`pp-grupo${modelo.foco === g.id ? " foco" : ""}`}>
      <div className="pp-grupo-cabeca">
        <span className="pp-numero" title="O número do painel (o agente usa esse número)">{numero}</span>
        <Seletor className="campo mini" value={g.modo} aoMudar={(v) => mudarG((x) => ({ ...x, modo: v as Modo }))} title="Como as abas deste painel ficam arrumadas">
          {MODOS.map(([v, nome]) => <option key={v} value={v}>{nome}</option>)}
        </Seletor>
        <span style={{ flex: 1 }} />
        <button className={`btn-icone mini${modelo.foco === g.id ? " ligado" : ""}`} title="O foco começa neste painel" onClick={() => gravar({ ...modelo, foco: g.id })}><Star size={13} /></button>
        <button className="btn-icone mini" title="Dividir: um painel à direita deste" onClick={() => gravar(M.dividirNoModelo(modelo, g.id, "dir"))}><Columns2 size={13} /></button>
        <button className="btn-icone mini" title="Dividir: um painel embaixo deste" onClick={() => gravar(M.dividirNoModelo(modelo, g.id, "baixo"))}><Rows2 size={13} /></button>
        {modelo.grupos.length > 1 && <button className="btn-icone mini" title="Tirar este painel" onClick={() => gravar(M.tirarDoModelo(modelo, g.id))}><Trash2 size={13} /></button>}
      </div>
      <div className="pp-abas">
        {g.abas.map((a, i) => (
          <div key={i} className={`pp-aba${i === g.ativa ? " ativa" : ""}`}>
            <button className="pp-aba-nome" title="Esta fica à frente" onClick={() => mudarG((x) => ({ ...x, ativa: i }))}>
              <span className="pp-aba-icone">{M.iconeDaPeca(a)}</span>
              <span className="pp-aba-texto">{M.nomeDaPeca(a, todos)}</span>
            </button>
            <button className="btn-icone mini" title="Para cima" disabled={i === 0} onClick={() => trocar(i, -1)}><ArrowUp size={12} /></button>
            <button className="btn-icone mini" title="Para baixo" disabled={i === g.abas.length - 1} onClick={() => trocar(i, 1)}><ArrowDown size={12} /></button>
            <button className="btn-icone mini" title="Tirar" onClick={() => tirar(i)}><X size={12} /></button>
          </div>
        ))}
        {g.abas.length === 0 && <div className="pp-vazio">vazio</div>}
        <NovaAba visoes={visoes} programas={programas} aoEscolher={(a) => mudarG((x) => ({ ...x, abas: [...x.abas, a], ativa: x.abas.length ? x.ativa : 0 }))} />
      </div>
    </div>
  );
}

/** O menu "+ Aba": os especiais, as visões, um documento pelo nome, pastas, agentes e shells. */
function NovaAba({ visoes, programas, aoEscolher }: { visoes: Visao[]; programas: Programas; aoEscolher: (a: M.Peca) => void }) {
  const pop = usePopover();
  const [q, setQ] = useState("");
  const [achados, setAchados] = useState<Item[]>([]);
  const [url, setUrl] = useState("");
  useEffect(() => {
    if (!q.trim()) { setAchados([]); return; }
    const t = window.setTimeout(() => api.itens({ q }).then((r) => setAchados(r.slice(0, 8))).catch(() => {}), 150);
    return () => window.clearTimeout(t);
  }, [q]);
  const escolher = (a: M.Peca) => { aoEscolher(a); pop.fechar(); setQ(""); setUrl(""); };
  const item = (a: M.Peca, rotulo?: string) => (
    <button className="menu-item" onClick={() => escolher(a)}>
      <span style={{ width: 16, textAlign: "center" }}>{M.iconeDaPeca(a)}</span> {rotulo ?? M.nomeDaPeca(a)}
    </button>
  );
  return (
    <>
      <button className="pp-mais" onClick={pop.abrir}><Plus size={12} /> Aba</button>
      {pop.ancora && (
        <Popover ancora={pop.ancora} aoFechar={pop.fechar} largura={280}>
          <div className="pp-menu">
            <div className="menu-rotulo">Especiais</div>
            {item({ t: "documento" }, "Documento do workspace")}
            {item({ t: "pasta" }, "Arquivos da pasta do workspace")}
            {item({ t: "pasta", arvore: true }, "Árvore da pasta do workspace")}
            {item({ t: "rota", rota: { v: "inicio" }, nome: "Início" })}
            {item({ t: "rota", rota: { v: "chat" }, nome: "Swarm" })}
            {item({ t: "rota", rota: { v: "cofre" }, nome: "Cofre" })}
            {item({ t: "rota", rota: { v: "consulta", titulo: "Favoritos", icone: "⭐", filtro: { favoritos: true } }, nome: "Favoritos" })}
            {item({ t: "rota", rota: { v: "lixeira" }, nome: "Lixeira" })}
            <div className="menu-rotulo">Agentes</div>
            {programas.agentes.map((a) => <div key={a.id}>{item({ t: "terminal", programa: a.id, nome: a.nome }, a.nome)}</div>)}
            {programas.agentes.length === 0 && <div className="pp-nada">Nenhum agente ligado (Configurações → Integrações).</div>}
            <div className="menu-rotulo">Terminal</div>
            {item({ t: "terminal" }, "Shell padrão")}
            {programas.shells.map((s) => <div key={s.id}>{item({ t: "terminal", shell: s.id, nome: s.nome }, s.nome)}</div>)}
            <div className="menu-rotulo">Visões</div>
            {visoes.map((v) => <div key={v.id}>{item({ t: "visao", nome: v.nome }, v.nome)}</div>)}
            <div className="menu-rotulo">Um documento</div>
            <input className="campo" placeholder="Procurar pelo título ou código…" value={q} onChange={(e) => setQ(e.target.value)} style={{ margin: "2px 6px 4px", width: "calc(100% - 12px)" }} />
            {achados.map((it) => <div key={it.id}>{item({ t: "doc", codigo: it.codigo, titulo: it.titulo || "Sem título" })}</div>)}
            <div className="menu-rotulo">Um site</div>
            <form onSubmit={(e) => { e.preventDefault(); if (/^https?:\/\//.test(url)) escolher({ t: "rota", rota: { v: "site", url }, nome: url.replace(/^https?:\/\//, "") }); }}>
              <input className="campo" placeholder="https://… e Enter" value={url} onChange={(e) => setUrl(e.target.value)} style={{ margin: "2px 6px 6px", width: "calc(100% - 12px)" }} />
            </form>
          </div>
        </Popover>
      )}
    </>
  );
}
