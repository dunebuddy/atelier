import { mudarBarra, TRILHO, useBarraFechada } from "../deslizarBarra";
import type { SecaoConfig } from "./Configuracoes";
import { useEffect, useRef, useState, type ReactNode } from "react";
import {Activity, Check, ChevronDown, ChevronRight, ExternalLink, Layers, Link2, List, ListTree, Lock, MessagesSquare, Plus, Search, Settings2, Star, Trash2 } from "lucide-react";
import { abrirJanelaDoWorkspace } from "../janela";
import { api, Workspaces, Esquema, Item, Visao } from "../api";
import { falhou, guardar, ler, mostrar, Rota } from "../ui";
import { useSinal } from "./chat/estado";
import { datasDo } from "../visao";
import { visivelNaVisao } from "./Visao";
import { ouvirDados, type OuvinteDeDados } from "../dados";
import { Popover, usePopover } from "./Popover";
import { ArvoreVisao } from "./Arvore";
import { copiarLink, linkVisao, linkWorkspace } from "../links";
import { menuDe } from "../menuContexto";
import { itensDeAbrir, itensDoDocumento } from "../menus";

/** Navegação da janela com o foco: voltar, avançar e a lista do histórico. */
export interface Navegacao {
  podeVoltar: boolean;
  podeAvancar: boolean;
  voltar: () => void;
  avancar: () => void;
  passos: { rotulo: string; atual: boolean }[];
  irPara: (i: number) => void;
}

/** As partes da barra: cada ícone da coluna abre a sua no painel ao lado. */
type Parte = "favoritos" | "visoes" | "consultas";

export function Sidebar({
  visoes, esquema, rota, ir, workspaces, abrirConfig, trocarWorkspace, aoMudarVisoes, largura, setLargura,
}: {
  largura: number;
  setLargura: (n: number) => void;
  visoes: Visao[];
  esquema: Esquema;
  rota: Rota;
  ir: (r: Rota) => void;
  workspaces: Workspaces | null;
  abrirConfig: (secao?: SecaoConfig) => void;
  trocarWorkspace: (caminho: string) => void;
  aoMudarVisoes: () => Promise<void>;
}) {
  const fechada = useBarraFechada();
  const seletor = usePopover();
  const [parte, setParte] = useState<Parte>(() => ler("sidebarParte", "visoes"));
  useEffect(() => guardar("sidebarParte", parte), [parte]);
  const [fechados, setFechados] = useState<string[]>(() => ler("gruposFechados", []));
  const [arrastando, setArrastando] = useState<number | null>(null);
  const [sobre, setSobre] = useState<number | string | null>(null);
  const [contagens, setContagens] = useState<Record<number, number>>({});
  const [focada, setFocada] = useState<number | null>(() => ler("visaoFocada", null));
  useEffect(() => guardar("visaoFocada", focada), [focada]);
  const visaoFocada = focada != null ? visoes.find((v) => v.id === focada) : undefined;

  // arrastar a borda direita muda a largura (fica guardada)
  const arrastarBorda = (e: React.MouseEvent) => {
    e.preventDefault();
    const x0 = e.clientX, l0 = largura;
    const mover = (ev: MouseEvent) => setLargura(Math.min(520, Math.max(220, l0 + ev.clientX - x0)));
    const soltar = () => { window.removeEventListener("mousemove", mover); window.removeEventListener("mouseup", soltar); document.body.classList.remove("redimensionando"); };
    document.body.classList.add("redimensionando");
    window.addEventListener("mousemove", mover);
    window.addEventListener("mouseup", soltar);
  };

  // contagem ao lado de cada visão (menos a linha do tempo); relê a cada 30 s, ao voltar para a janela e quando o
  // banco muda (`atelier:dados`, no máximo a cada ~1,5 s, nunca escondida e sem empilhar rodadas). A dependência é a
  // assinatura das visões, não o objeto: `esquema` e `visoes` chegam em sequência e não podem disparar 2–3 rodadas.
  const esquemaRef = useRef(esquema);
  esquemaRef.current = esquema;
  const visoesRef = useRef(visoes);
  visoesRef.current = visoes;
  const assinaturaVisoes = visoes.map((v) => `${v.id}:${v.layout ?? ""}:${JSON.stringify(v.filtro ?? {})}`).join("|");
  const contador = useRef<OuvinteDeDados | null>(null);
  useEffect(() => {
    const contar = () => Promise.all(visoesRef.current.map(async (v) => {
      if (v.layout === "linha") return null;
      const datas = v.filtro?.periodo ? datasDo(v.filtro.periodo) : null;
      try {
        const l = await api.itensDaVisao(v.filtro ?? {}, datas);
        return [v.id, l.filter((i) => visivelNaVisao(esquemaRef.current, v.filtro ?? {}, i)).length] as const;
      } catch {
        return null;
      }
    })).then((rs) => setContagens((c) => {
      let n = c;
      for (const r of rs) if (r && n[r[0]] !== r[1]) n = { ...n, [r[0]]: r[1] };
      return n;
    }));
    const o = ouvirDados(contar);
    contador.current = o;
    o.pedir(true);
    // escondido (minimizado, na bandeja) não conta; ao voltar, o focus conta de novo
    const t = window.setInterval(() => { if (!document.hidden) o.pedir(false); }, 30000);
    return () => { window.clearInterval(t); o.parar(); contador.current = null; };
  }, [assinaturaVisoes]);
  // o esquema mudou (propriedade, opção...): conta de novo, mas sem furar o intervalo mínimo
  const primeiroEsquema = useRef(true);
  useEffect(() => {
    if (primeiroEsquema.current) { primeiroEsquema.current = false; return; }
    contador.current?.pedir(false);
  }, [esquema]);

  // arrastar uma visão para cima de outra: fica antes dela e no mesmo grupo
  const soltar = async (id: number, alvo: Visao | null, grupo: string | null) => {
    const v = visoes.find((x) => x.id === id);
    setArrastando(null);
    setSobre(null);
    if (!v || v.id === alvo?.id) return;
    const resto = visoes.filter((x) => x.id !== v.id);
    const pos = alvo ? resto.findIndex((x) => x.id === alvo.id) : resto.length;
    const nova = [...resto.slice(0, pos), { ...v, grupo }, ...resto.slice(pos)];
    try {
      await Promise.all(
        nova.map((x, i) => {
          const d: Partial<Visao> = {};
          if (x.ordem !== i + 1) d.ordem = i + 1;
          if (x.id === v.id && (v.grupo ?? null) !== grupo) d.grupo = grupo ?? "";
          return Object.keys(d).length ? api.atualizarVisao(x.id, d) : Promise.resolve();
        }),
      );
      await aoMudarVisoes();
    } catch (e) {
      falhou(e);
    }
  };

  // o clique que encerra um arrasto não abre a visão
  const acabouDeArrastar = useRef(false);
  /** Arrastar com eventos de ponteiro (o arrastar HTML5 não funciona no app instalado: o Tauri segura no Windows).
   *  Solta em cima de uma visão (fica antes dela, no grupo dela) ou do título de um grupo (vai para o começo dele). */
  const pegar = (v: Visao) => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    const y0 = e.clientY;
    let ativo = false;
    let alvo: string | null = null;
    const debaixo = (x: number, y: number) => document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-soltar-visao]")?.dataset.soltarVisao ?? null;
    const mover = (ev: PointerEvent) => {
      if (!ativo && Math.abs(ev.clientY - y0) < 6) return;
      if (!ativo) {
        ativo = true;
        setArrastando(v.id);
        document.body.classList.add("arrastando-visao");
      }
      alvo = debaixo(ev.clientX, ev.clientY);
      setSobre(alvo == null ? null : alvo.startsWith("g:") ? alvo : Number(alvo));
    };
    const fim = () => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", fim);
      document.body.classList.remove("arrastando-visao");
      if (!ativo) return;
      acabouDeArrastar.current = true;
      setTimeout(() => (acabouDeArrastar.current = false), 0);
      if (alvo == null) { setArrastando(null); setSobre(null); return; }
      if (alvo.startsWith("g:")) {
        const g = alvo.slice(2);
        soltar(v.id, visoes.find((x) => x.grupo === g && x.id !== v.id) ?? null, g);
      } else {
        const a = visoes.find((x) => x.id === Number(alvo)) ?? null;
        soltar(v.id, a, a?.grupo ?? null);
      }
    };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", fim);
  };

  const alternarGrupo = (g: string) => {
    const n = fechados.includes(g) ? fechados.filter((x) => x !== g) : [...fechados, g];
    setFechados(n);
    guardar("gruposFechados", n);
  };

  const linha = (v: Visao) => (
    <button
      key={v.id}
      data-soltar-visao={v.id}
      onPointerDown={pegar(v)}
      onContextMenu={menuDe(() => [
        ...itensDeAbrir({ v: "visao", id: v.id }, ir),
        { rotulo: "Ver os documentos aqui na barra", icone: <ListTree size={14} />, ao: () => setFocada(v.id) },
        "sep",
        { rotulo: "Copiar link da visão", icone: <Link2 size={14} />, ao: () => copiarLink(linkVisao(v.nome)) },
      ])}
      className={`sb-item${rota.v === "visao" && rota.id === v.id ? " ativo" : ""}${sobre === v.id ? " soltar-antes" : ""}${arrastando === v.id ? " arrastando" : ""}`}
      onClick={() => { if (!acabouDeArrastar.current) ir({ v: "visao", id: v.id }); }}
    >
      <span className="tipo-chip">{v.icone}</span>
      <span className="rotulo">{v.nome}</span>
      {contagens[v.id] != null && <span className="conta">{contagens[v.id]}</span>}
      <span className="sb-expandir" role="button" title="Ver os documentos aqui na barra" onClick={(e) => { e.stopPropagation(); setFocada(v.id); }}>
        <ListTree size={13} />
      </span>
    </button>
  );

  const soltas = visoes.filter((v) => !v.grupo);
  const grupos: string[] = [];
  for (const v of visoes) if (v.grupo && !grupos.includes(v.grupo)) grupos.push(v.grupo);

  const novaVisao = async () => {
    try {
      const { id } = await api.criarVisao({ nome: "Nova visão", icone: "◇", layout: "tabela", filtro: {}, config: {} });
      await aoMudarVisoes();
      ir({ v: "visao", id });
    } catch (e) {
      falhou(e);
    }
  };

  // consultas salvas (mudam quando se salva ou apaga uma)
  const [consultas, setConsultas] = useState<{ id: number; nome: string; sql: string }[]>([]);
  useEffect(() => {
    const carregar = () => api.consultas().then(setConsultas).catch(() => setConsultas([]));
    const o = ouvirDados(carregar);
    const agora = () => o.pedir(true);
    o.pedir(true);
    window.addEventListener("atelier:consultas", agora);
    return () => { window.removeEventListener("atelier:consultas", agora); o.parar(); };
  }, [workspaces?.ativa?.caminho]);

  // favoritos: os documentos com estrela, um por um
  const [favoritos, setFavoritos] = useState<Item[]>([]);
  useEffect(() => {
    const carregar = () => api.itensDaVisao({ favoritos: true }, null).then(setFavoritos).catch(() => setFavoritos([]));
    const o = ouvirDados(carregar);
    const agora = () => o.pedir(true);
    o.pedir(true);
    window.addEventListener("atelier:favoritos", agora);
    return () => { window.removeEventListener("atelier:favoritos", agora); o.parar(); };
  }, [workspaces?.ativa?.caminho]);

  // a coluna de ícones: clicar na parte que já está aberta recolhe a barra
  const icone = (id: Parte, nome: string, desenho: ReactNode) => (
    <button className={`sb-botao${parte === id ? " ativo" : ""}`} title={nome} aria-label={nome} aria-expanded={!fechada && parte === id}
      onClick={() => { if (!fechada && parte === id) mudarBarra(true); else { setParte(id); mudarBarra(false); } }}>{desenho}</button>
  );
  const titulo = (nome: string, dica: string, desenho: ReactNode, aoClicar: () => void) => (
    <div className="sb-titulo"><span>{nome}</span><button className="btn-icone" title={dica} aria-label={dica} onClick={aoClicar}>{desenho}</button></div>
  );

  const doChat = useSinal();
  return (
    <aside className={`sidebar${fechada ? " fechada" : ""}`} style={{ width: fechada ? TRILHO : Math.max(220, largura) }}>
      <nav className="sb-faixa">
        {icone("favoritos", "Favoritos", <Star />)}
        {icone("visoes", "Visões", <Layers />)}
        {icone("consultas", "Consultas", <Search />)}
        <span className="sb-vao" />
        <button className={`sb-botao${rota.v === "chat" ? " aberto" : ""}`} aria-label="Swarm" onClick={() => mostrar({ v: "chat" })}
          title={doChat === "espera" ? "Swarm: alguém espera a sua resposta" : doChat === "novo" ? "Swarm: há mensagens novas" : "Swarm"}>
          <MessagesSquare />{doChat && <i className={`sb-sinal ${doChat}`} />}
        </button>
        <button className={`sb-botao${rota.v === "cofre" ? " aberto" : ""}`} title="Cofre de segredos do workspace (criptografado)" aria-label="Cofre" onClick={() => ir({ v: "cofre" })}><Lock /></button>
        <button className={`sb-botao${rota.v === "desempenho" ? " aberto" : ""}`} title="Desempenho: o que demora, memória e processador" aria-label="Desempenho" onClick={() => ir({ v: "desempenho" })}><Activity /></button>
        <button className={`sb-botao${rota.v === "lixeira" ? " aberto" : ""}`} title="Lixeira" aria-label="Lixeira" onClick={() => ir({ v: "lixeira" })}><Trash2 /></button>
        <button className="sb-botao" title={`Workspace ${workspaces?.ativa?.nome ?? ""}: trocar`} aria-label="Trocar de workspace" onClick={seletor.abrir}>
          <span className="workspace-icone">{workspaces?.ativa?.nome.slice(0, 1).toUpperCase() ?? "?"}</span>
        </button>
        <button className="sb-botao" title="Configurações do workspace (tipos, modelos, bancada)" aria-label="Configurações do workspace" onClick={() => abrirConfig("workspace")}><Settings2 /></button>
      </nav>

      {!fechada && <div className="sb-painel">
        {parte === "visoes" && (visaoFocada ? (
          <div className="sb-rolagem">
            <ArvoreVisao visao={visaoFocada} esquema={esquema} rota={rota} ir={ir} aoSair={() => setFocada(null)} aoMudarVisoes={aoMudarVisoes} />
          </div>
        ) : <>
          {titulo("Visões", "Nova visão", <Plus size={15} />, novaVisao)}
          <div className="sb-rolagem">
            {soltas.map(linha)}
            {grupos.map((g) => {
              const fechado = fechados.includes(g), dela = visoes.filter((v) => v.grupo === g);
              return (
                <div key={g} className="sb-grupo">
                  <button
                    data-soltar-visao={`g:${g}`}
                    className={`sb-grupo-titulo${sobre === `g:${g}` ? " soltar-antes" : ""}`}
                    aria-expanded={!fechado}
                    onClick={() => alternarGrupo(g)}
                  >
                    {fechado ? <ChevronRight size={14} /> : <ChevronDown size={14} />} <span className="rotulo">{g}</span> <span className="sb-selo">{dela.length}</span>
                  </button>
                  {!fechado && dela.map(linha)}
                </div>
              );
            })}
          </div>
        </>)}
        {parte === "favoritos" && <>
          {titulo("Favoritos", "Abrir como lista no painel", <List size={15} />, () => ir({ v: "consulta", titulo: "Favoritos", icone: "⭐", filtro: { favoritos: true } }))}
          <div className="sb-rolagem">
            {favoritos.length === 0 && <p className="sb-vazio">Marque a estrela de um documento para ele aparecer aqui.</p>}
            {favoritos.map((f) => (
              <button key={f.id} className={`sb-item${rota.v === "item" && rota.id === f.id ? " ativo" : ""}`} title={`#${f.codigo}`} onClick={() => ir({ v: "item", id: f.id })} onContextMenu={menuDe(() => itensDoDocumento(esquema, f, { ir }))}>
                <span className="tipo-chip">{esquema.tipos.find((x) => x.id === f.tipo_id)?.icone ?? "·"}</span>
                <span className="rotulo">{f.titulo || "Sem título"}</span>
              </button>
            ))}
          </div>
        </>}
        {parte === "consultas" && <>
          {titulo("Consultas", "Nova consulta (SQL só de leitura)", <Plus size={15} />, () => ir({ v: "sql" }))}
          <div className="sb-rolagem">
            {consultas.length === 0 && <p className="sb-vazio">As consultas que você salvar aparecem aqui.</p>}
            {consultas.map((c) => (
              <button key={c.id} className={`sb-item${rota.v === "sql" && rota.id === c.id ? " ativo" : ""}`} title={c.sql} onClick={() => ir({ v: "sql", id: c.id })} onContextMenu={menuDe(() => itensDeAbrir({ v: "sql", id: c.id }, ir))}>
                <span className="tipo-chip">🔎</span>
                <span className="rotulo">{c.nome}</span>
              </button>
            ))}
          </div>
        </>}
      </div>}
      {!fechada && <div className="sb-alca" onMouseDown={arrastarBorda} title="Arraste para mudar a largura" />}

      {seletor.ancora && workspaces && (
        <Popover ancora={seletor.ancora} aoFechar={seletor.fechar} largura={260}>
          <div className="menu-rotulo">Workspaces</div>
          {workspaces.workspaces.map((b) => (
            <button
              key={b.caminho}
              className="menu-item"
              title={b.caminho}
              onContextMenu={menuDe(() => [
                ...(b.caminho === workspaces.ativa?.caminho ? [] : [
                  { rotulo: "Trocar para este workspace", icone: <Check size={14} />, ao: () => { seletor.fechar(); trocarWorkspace(b.caminho); } },
                  { rotulo: "Abrir em nova janela", icone: <ExternalLink size={14} />, ao: () => { seletor.fechar(); abrirJanelaDoWorkspace(b.caminho, b.nome); } },
                ]),
                { rotulo: "Copiar link do workspace", icone: <Link2 size={14} />, ao: () => { seletor.fechar(); copiarLink(linkWorkspace(b.nome)); } },
              ])}
              onClick={() => { seletor.fechar(); if (b.caminho !== workspaces.ativa?.caminho) trocarWorkspace(b.caminho); }}
            >
              <span className="workspace-icone pequeno">{b.nome.slice(0, 1).toUpperCase()}</span> {b.nome}
              {b.caminho === workspaces.ativa?.caminho ? (
                <span className="dir"><Check size={14} /></span>
              ) : (
                <span className="dir btn-icone mini" role="button" title="Abrir em nova janela (esta fica como está)"
                  onClick={(e) => { e.stopPropagation(); seletor.fechar(); abrirJanelaDoWorkspace(b.caminho, b.nome); }}>
                  <ExternalLink size={13} />
                </span>
              )}
            </button>
          ))}
          <div className="menu-sep" />
          <button className="menu-item" onClick={() => { seletor.fechar(); abrirConfig("workspaces"); }}>
            <Settings2 size={14} /> Gerenciar workspaces…
          </button>
        </Popover>
      )}
    </aside>
  );
}
