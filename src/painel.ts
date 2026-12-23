// Painel de trabalho: grupos de janelas (os "painéis" numerados 0, 1, 2... para o agente; no código ainda `metades`,
// de quando eram só dois lado a lado) arrumados numa árvore de divisões (`arranjo`): colunas lado a lado e linhas
// uma embaixo da outra, aninhadas como se quiser (arrastar uma aba para a borda de um grupo ou do painel cria a
// divisão). Cada grupo tem janelas abertas (item, visão, terminal, arquivos...) e um modo de arrumar: abas, tile (um
// principal e o resto empilhado, como o MonadTall do Qtile) ou fita (colunas que rolam na horizontal, como o Niri).
// Cada janela tem a sua própria navegação (voltar/avançar). Tudo aqui é função pura sobre o estado; o App guarda o
// estado e desenha.
import { Rota } from "./ui";

export type Modo = "abas" | "tile" | "fita";

export interface Janela {
  id: string;
  hist: Rota[];
  pos: number;
  /** fita: fração do painel (1 = inteiro, 2 = metade, 3 = um terço, 4 = um quarto) */
  largura: number;
  /** fita: fica embaixo da janela anterior, na mesma coluna */
  empilhada?: boolean;
  /** como aparece na aba (vem do conteúdo: título do item, nome da visão...) */
  titulo?: string;
  icone?: string;
  tipo_id?: number | null;
  /** nome de cada lugar por onde a janela passou (para a lista do histórico) */
  rotulos?: Record<string, string>;
  /** fixada (alfinete): nunca troca de conteúdo (o que se abre nela vai para uma janela nova) e só o Paulo fecha */
  fixada?: boolean;
}

export interface Metade {
  /** fixo enquanto o grupo existe (a árvore do arranjo aponta para ele) */
  id?: string;
  janelas: Janela[];
  ativa: string | null;
  modo: Modo;
  /** tile: largura do principal, em fração (0.3 a 0.8) */
  proporcao: number;
  /** escondida pelo Ctrl+\ (todos menos o painel 0): as janelas ficam lá, intactas, e voltam como estavam */
  escondida?: boolean;
}

/** A árvore do arranjo: um grupo (`g` = id da metade) ou uma divisão `d` (h = lado a lado, v = um embaixo do outro)
 *  com os filhos `f` e o tamanho de cada um `t` (frações que somam 1). */
export type No = { g: string } | { d: "h" | "v"; f: No[]; t: number[] };

export interface EstadoPainel {
  /** os grupos, na ordem de leitura do arranjo (de cima para baixo, da esquerda para a direita): o índice é o número
   *  do painel que o agente e os atalhos usam */
  metades: Metade[];
  /** onde fica cada grupo; sem ele (estado antigo), as metades ficam lado a lado com a `divisao` */
  arranjo?: No;
  /** acabou de nascer (bancada nova): o App troca pelo painel padrão, se houver um; não vai para o disco */
  novo?: boolean;
  /** metade com o foco (onde a barra lateral e o Ctrl+K abrem as coisas) */
  foco: number;
  /** estado antigo (antes do arranjo): fração da largura da primeira de duas metades */
  divisao: number;
  /** Modo Zen: a janela ativa do painel com foco ocupa o painel inteiro (as outras ficam escondidas, sem desmontar) */
  maximizada?: boolean;
  /** expandida (duplo clique, Ctrl+Alt+Shift+J): a janela ocupa 85% do painel e o resto fica à vista, espremido.
   *  É um modo: enquanto ligado, segue o foco (a janela com foco é a expandida); sai com duplo clique ou o botão. */
  expandida?: string | null;
}

/** Quanto do painel a janela expandida ocupa. */
export const EXPANDIR = 0.85;

/** Mais de um grupo à vista? */
export const duasVisiveis = (e: EstadoPainel) => e.metades.filter((m) => !m.escondida).length > 1;
/** Há grupos escondidos (Ctrl+\)? */
export const haEscondidos = (e: EstadoPainel) => e.metades.some((m) => m.escondida);

/** Foco foi para um grupo escondido: os escondidos voltam (o que se abre lá aparece). */
function mostrar(e: EstadoPainel): EstadoPainel {
  if (!e.metades[e.foco]?.escondida) return e;
  return { ...e, metades: e.metades.map((m) => (m.escondida ? { ...m, escondida: false } : m)) };
}

/** Com o expandido ligado, ele passa para a janela com foco (trocar de aba ou de lado não desliga o modo). */
function seguirFoco(e: EstadoPainel): EstadoPainel {
  if (!e.expandida) return e;
  const id = janelaAtiva(e)?.id ?? null;
  return id === e.expandida ? e : { ...e, expandida: id };
}

export const LARGURAS = [1, 2, 3, 4];

let seq = 0;
const novoId = (p = "j") => `${p}${Date.now().toString(36)}${(seq++).toString(36)}`;

function novoGrupo(modo: Modo = "abas", janelas: Janela[] = []): Metade {
  return { id: novoId("g"), janelas, ativa: janelas[0]?.id ?? null, modo, proporcao: 0.6 };
}

// ---------- o arranjo (a árvore de divisões) ----------

const ehGrupo = (n: No): n is { g: string } => "g" in n;

/** Os ids dos grupos, na ordem de leitura. */
export function gruposEmOrdem(n: No): string[] {
  return ehGrupo(n) ? [n.g] : n.f.flatMap(gruposEmOrdem);
}

/** O arranjo do estado (estado antigo sem arranjo: as metades lado a lado). Supõe que as metades têm id. */
function arranjoDe(e: EstadoPainel): No {
  if (e.arranjo) return e.arranjo;
  const ids = e.metades.map((m) => m.id!);
  if (ids.length === 1) return { g: ids[0] };
  const d = Math.min(0.8, Math.max(0.2, e.divisao || 0.5));
  return { d: "h", f: ids.map((g) => ({ g })), t: ids.length === 2 ? [d, 1 - d] : ids.map(() => 1 / ids.length) };
}

/** Arruma a árvore: tira grupos que não existem, desfaz divisões de um filho só, junta divisão dentro de divisão na
 *  mesma direção e acerta os tamanhos (somam 1). */
export function limparNo(n: No, existe: (g: string) => boolean): No | null {
  if (ehGrupo(n)) return existe(n.g) ? n : null;
  const f: No[] = [];
  const t: number[] = [];
  n.f.forEach((x, i) => {
    const c = limparNo(x, existe);
    if (!c) return;
    const tam = n.t[i] ?? 1 / n.f.length;
    // a mesma direção dentro: os netos sobem, com a fatia do filho repartida
    if (!ehGrupo(c) && c.d === n.d) c.f.forEach((y, k) => { f.push(y); t.push(tam * c.t[k]); });
    else { f.push(c); t.push(tam); }
  });
  if (!f.length) return null;
  if (f.length === 1) return f[0];
  const soma = t.reduce((a, b) => a + b, 0) || 1;
  return { d: n.d, f, t: t.map((x) => x / soma) };
}

/** Deixa o estado consistente depois de mexer na estrutura: todo grupo com id e na árvore (e só os que existem),
 *  as metades na ordem de leitura, o foco no mesmo grupo de antes. */
export function normalizar(e: EstadoPainel): EstadoPainel {
  let metades = e.metades.map((m) => (m.id ? m : { ...m, id: novoId("g") }));
  if (!metades.length) metades = [novoGrupo()];
  const focado = metades[Math.min(Math.max(0, e.foco), metades.length - 1)]?.id;
  const ids = new Set(metades.map((m) => m.id!));
  let arv = limparNo(arranjoDe({ ...e, metades }), (g) => ids.has(g)) ?? { g: metades[0].id! };
  // grupo que não estava na árvore: entra como coluna à direita
  const naArvore = new Set(gruposEmOrdem(arv));
  for (const m of metades) if (!naArvore.has(m.id!)) arv = colocar(arv, m.id!, "dir");
  arv = limparNo(arv, () => true)!;
  const ordem = gruposEmOrdem(arv);
  const porId = new Map(metades.map((m) => [m.id!, m]));
  metades = ordem.map((g) => porId.get(g)!);
  const foco = Math.max(0, metades.findIndex((m) => m.id === focado));
  return { ...e, metades, arranjo: arv, foco };
}

export type Lado = "esq" | "dir" | "cima" | "baixo";
const direcao = (l: Lado): "h" | "v" => (l === "esq" || l === "dir" ? "h" : "v");
const antes = (l: Lado) => l === "esq" || l === "cima";

/** Põe o grupo `g` na borda `lado` do nó inteiro (uma coluna nova à direita do painel, uma linha inteira embaixo...).
 *  A fatia nova fica com a metade do espaço se é a segunda, senão com uma parte igual. */
export function colocar(n: No, g: string, lado: Lado): No {
  const d = direcao(lado);
  const novo: No = { g };
  if (!ehGrupo(n) && n.d === d) {
    const k = n.f.length + 1;
    const t = n.t.map((x) => (x * (k - 1)) / k);
    return antes(lado) ? { d, f: [novo, ...n.f], t: [1 / k, ...t] } : { d, f: [...n.f, novo], t: [...t, 1 / k] };
  }
  return { d, f: antes(lado) ? [novo, n] : [n, novo], t: [0.5, 0.5] };
}

/** Divide o grupo `alvo`: o grupo `g` entra ao lado dele (`lado`), dividindo o lugar dele ao meio. */
export function dividirGrupo(n: No, alvo: string, g: string, lado: Lado): No {
  if (ehGrupo(n)) return n.g === alvo ? colocar(n, g, lado) : n;
  const d = direcao(lado);
  const i = n.f.findIndex((x) => ehGrupo(x) && x.g === alvo);
  // o alvo é filho direto de uma divisão na mesma direção: o novo vira irmão, com metade da fatia do alvo
  if (i >= 0 && n.d === d) {
    const meia = n.t[i] / 2;
    const f = [...n.f];
    const t = [...n.t];
    const k = antes(lado) ? i : i + 1;
    t[i] = meia;
    f.splice(k, 0, { g });
    t.splice(k, 0, meia);
    return { d: n.d, f, t };
  }
  return { ...n, f: n.f.map((x) => dividirGrupo(x, alvo, g, lado)) };
}

// ---------- geometria do arranjo ----------

export interface Retangulo { x: number; y: number; w: number; h: number }
/** Alça entre dois filhos de uma divisão: arrastar muda o tamanho dos dois. `caminho` acha a divisão na árvore. */
export interface Alca { caminho: number[]; i: number; d: "h" | "v"; r: Retangulo; inicio: number; total: number }

/** Onde fica cada grupo à vista dentro de `r` (os escondidos não ocupam lugar) e as alças entre eles. `destaque`:
 *  o grupo da janela expandida (os ancestrais dele dão 85% do espaço para o lado dele). */
export function geometria(arv: No, r: Retangulo, visivel: (g: string) => boolean, vao: number, destaque?: string | null) {
  const grupos = new Map<string, Retangulo>();
  const alcas: Alca[] = [];
  const temVisivel = (n: No): boolean => (ehGrupo(n) ? visivel(n.g) : n.f.some(temVisivel));
  const contem = (n: No, g: string): boolean => (ehGrupo(n) ? n.g === g : n.f.some((x) => contem(x, g)));
  const andar = (n: No, r: Retangulo, caminho: number[]) => {
    if (ehGrupo(n)) { if (visivel(n.g)) grupos.set(n.g, r); return; }
    const idx = n.f.map((_, i) => i).filter((i) => temVisivel(n.f[i]));
    if (!idx.length) return;
    let t = idx.map((i) => n.t[i]);
    const soma = t.reduce((a, b) => a + b, 0) || 1;
    t = t.map((x) => x / soma);
    const k = destaque ? idx.findIndex((i) => contem(n.f[i], destaque)) : -1;
    if (k >= 0 && idx.length > 1) {
      const resto = t.reduce((a, b, i) => (i === k ? a : a + b), 0) || 1;
      t = t.map((x, i) => (i === k ? EXPANDIR : (x / resto) * (1 - EXPANDIR)));
    }
    const h = n.d === "h";
    const total = (h ? r.w : r.h) - vao * (idx.length - 1);
    let pos = h ? r.x : r.y;
    idx.forEach((i, j) => {
      const tam = Math.round(total * t[j]);
      const ultimo = j === idx.length - 1;
      const fim = ultimo ? (h ? r.x + r.w : r.y + r.h) : pos + tam;
      const filho = h ? { x: pos, y: r.y, w: fim - pos, h: r.h } : { x: r.x, y: pos, w: r.w, h: fim - pos };
      andar(n.f[i], filho, [...caminho, i]);
      // a alça mexe no filho i e no próximo à vista (com o expandido ligado, não há alça: o tamanho é o do modo)
      if (!ultimo && k < 0) {
        alcas.push({
          caminho, i, d: n.d, inicio: h ? r.x : r.y, total: h ? r.w : r.h,
          r: h ? { x: fim, y: r.y, w: vao, h: r.h } : { x: r.x, y: fim, w: r.w, h: vao },
        });
      }
      pos = fim + vao;
    });
  };
  andar(arv, r, []);
  return { grupos, alcas };
}

/** Arrastar a alça: a borda entre o filho `i` e o seguinte (à vista) vai para a fração `frac` da divisão. */
export function moverAlca(e: EstadoPainel, caminho: number[], i: number, frac: number): EstadoPainel {
  const arv = arranjoDe(e);
  const mexer = (n: No, c: number[]): No => {
    if (ehGrupo(n)) return n;
    if (c.length) return { ...n, f: n.f.map((x, k) => (k === c[0] ? mexer(x, c.slice(1)) : x)) };
    const t = [...n.t];
    const j = t.findIndex((_, k) => k > i && t[k] > 0);
    if (j < 0) return n;
    const ate = t.slice(0, i).reduce((a, b) => a + b, 0);
    const par = t[i] + t[j];
    const minimo = 0.06;
    const novo = Math.min(par - minimo, Math.max(minimo, frac - ate));
    t[i] = novo;
    t[j] = par - novo;
    return { ...n, t };
  };
  return { ...e, arranjo: mexer(arv, caminho) };
}

/** Para onde vai uma janela solta pelo arrastar: na faixa de abas de um grupo (antes de uma aba, ou no fim), no meio
 *  de um grupo (vira aba dele), na borda de um grupo (divide o grupo) ou na borda do painel (coluna ou linha inteira). */
export type Destino =
  | { t: "aba"; mi: number; antes?: string }
  | { t: "lado"; mi: number; lado: Lado }
  | { t: "borda"; lado: Lado };

/** Solta a janela `id` no destino. O grupo de onde ela saiu, se ficou vazio, some. */
export function soltar(e: EstadoPainel, id: string, d: Destino): EstadoPainel {
  const n0 = normalizar(e);
  const achada = acharJanela(n0, id);
  if (!achada) return e;
  if (d.t === "aba") return limparVazio(mover(n0, id, d.mi, d.antes), achada.mi, id);
  const origem = n0.metades[achada.mi];
  // a única janela do grupo, solta na borda do próprio grupo: nada muda
  if (d.t === "lado" && d.mi === achada.mi && origem.janelas.length === 1) return e;
  const j = { ...achada.j, empilhada: false };
  const g = novoGrupo(origem.modo === "fita" ? "abas" : origem.modo, [j]);
  g.ativa = j.id;
  let metades = n0.metades.map((m) => {
    if (!m.janelas.some((x) => x.id === id)) return m;
    const janelas = m.janelas.filter((x) => x.id !== id);
    return { ...m, janelas, ativa: m.ativa === id ? janelas[0]?.id ?? null : m.ativa };
  });
  metades = [...metades, g];
  const arv = arranjoDe(n0);
  const arranjo = d.t === "borda" ? colocar(arv, g.id!, d.lado) : dividirGrupo(arv, n0.metades[d.mi].id!, g.id!, d.lado);
  const origemId = origem.id!;
  const vazia = metades.find((m) => m.id === origemId)!.janelas.length === 0;
  if (vazia) metades = metades.filter((m) => m.id !== origemId);
  const n = normalizar({ ...n0, metades, arranjo, foco: n0.foco });
  return seguirFoco({ ...n, foco: n.metades.findIndex((m) => m.id === g.id), expandida: n0.expandida ? j.id : null });
}

/** Depois de mover a janela `id` para outro grupo: o grupo de onde ela saiu (`mi`), se ficou vazio, some. */
function limparVazio(e: EstadoPainel, mi: number, id: string): EstadoPainel {
  const origem = e.metades[mi];
  if (!origem || origem.janelas.length || e.metades.length < 2 || origem.janelas.some((x) => x.id === id)) return e;
  return fecharGrupo(e, mi);
}

/** Tira o grupo `mi` (as janelas que ele tiver vão para o grupo vizinho). Com um grupo só, nada. */
export function fecharGrupo(e: EstadoPainel, mi: number): EstadoPainel {
  const n0 = normalizar(e);
  if (n0.metades.length < 2 || !n0.metades[mi]) return e;
  const sai = n0.metades[mi];
  const vizinho = mi > 0 ? mi - 1 : 1;
  const focado = n0.metades[n0.foco === mi ? vizinho : n0.foco].id;
  const metades = n0.metades
    .map((m, i) => (i === vizinho && sai.janelas.length ? { ...m, janelas: [...m.janelas, ...sai.janelas.map((j) => ({ ...j, empilhada: false }))] } : m))
    .filter((_, i) => i !== mi);
  const n = normalizar({ ...n0, metades });
  return seguirFoco({ ...n, foco: Math.max(0, n.metades.findIndex((m) => m.id === focado)) });
}

export const rotaDe = (j: Janela): Rota => j.hist[j.pos];

/** Terminal e arquivos não navegam para outra coisa: o que se abre "nele" vai para uma janela nova. */
export const fixa = (r: Rota) => r.v === "terminal" || r.v === "arquivos" || r.v === "pastas" || r.v === "site" || r.v === "conversa" || r.v === "chat" || r.v === "dados" || r.v === "tela";

export function novaJanela(r: Rota, largura = 2): Janela {
  return { id: novoId(), hist: [r], pos: 0, largura };
}

export function inicial(r: Rota): EstadoPainel {
  return normalizar({ metades: [novoGrupo("abas", [novaJanela(r)])], foco: 0, divisao: 0.5 });
}

/** Estado guardado. Os terminais voltam como janela (parados: o processo morreu com o app; a janela oferece reabrir). */
export function restaurar(e: EstadoPainel | null, padrao: Rota): EstadoPainel {
  if (!e?.metades?.length) return inicial(padrao);
  const metades = e.metades
    .map((m) => {
      const janelas = m.janelas.filter((j) => j.hist?.length && rotaDe(j));
      return { ...m, janelas, ativa: janelas.some((j) => j.id === m.ativa) ? m.ativa : janelas[0]?.id ?? null };
    });
  // estado de antes do arranjo (as duas metades lado a lado) vira árvore aqui
  return normalizar({ ...e, metades, foco: Math.min(e.foco, metades.length - 1) });
}

function trocarMetade(e: EstadoPainel, mi: number, f: (m: Metade) => Metade): EstadoPainel {
  return { ...e, metades: e.metades.map((m, i) => (i === mi ? f(m) : m)) };
}

function trocarJanela(e: EstadoPainel, id: string, f: (j: Janela) => Janela): EstadoPainel {
  return { ...e, metades: e.metades.map((m) => ({ ...m, janelas: m.janelas.map((j) => (j.id === id ? f(j) : j)) })) };
}

export function acharJanela(e: EstadoPainel, id: string): { mi: number; j: Janela } | null {
  for (let mi = 0; mi < e.metades.length; mi++) {
    const j = e.metades[mi].janelas.find((x) => x.id === id);
    if (j) return { mi, j };
  }
  return null;
}

/** Janela com o foco (a ativa da metade com o foco). */
export function janelaAtiva(e: EstadoPainel): Janela | null {
  const m = e.metades[e.foco];
  return m?.janelas.find((j) => j.id === m.ativa) ?? null;
}

/** Abre numa janela nova, logo depois da ativa da metade (`mi`, padrão: a do foco). */
export function abrirNova(e: EstadoPainel, r: Rota, mi = e.foco): EstadoPainel {
  const j = novaJanela(r);
  // expandido ligado: a nova (com o foco) é que fica grande
  return seguirFoco(mostrar({
    ...trocarMetade(e, mi, (m) => {
      const i = m.janelas.findIndex((x) => x.id === m.ativa);
      const janelas = [...m.janelas.slice(0, i + 1), j, ...m.janelas.slice(i + 1)];
      return { ...m, janelas, ativa: j.id };
    }),
    foco: mi,
  }));
}

/** Abre no outro painel (Ctrl+Alt+clique): o seguinte a `mi` (do último, o primeiro); com um só, nasce um à direita. */
export function abrirNoOutro(e: EstadoPainel, r: Rota, mi = e.foco): EstadoPainel {
  return abrirNaMetade(e, r, e.metades.length > 1 ? (mi + 1) % e.metades.length : 1, true);
}

/** Vai para `r` dentro da janela `id`; se ela está fixada, abre numa janela nova ao lado (na mesma metade). */
export function irOuNova(e: EstadoPainel, id: string, r: Rota): EstadoPainel {
  const a = acharJanela(e, id);
  if (a?.j.fixada) return abrirNova(e, r, a.mi);
  return irNaJanela(e, id, r);
}

export function alternarFixada(e: EstadoPainel, id: string): EstadoPainel {
  return trocarJanela(e, id, (j) => ({ ...j, fixada: !j.fixada }));
}

/** Abre no painel `mi` (0, 1, 2... na ordem de leitura; pedir um que não existe cria um à direita). `nova`: janela
 * nova; senão navega a janela ativa daquele painel (ou abre uma, se ele está vazio). */
export function abrirNaMetade(e: EstadoPainel, r: Rota, mi: number, nova = false): EstadoPainel {
  let n = e;
  if (mi >= n.metades.length) n = novoAoLado(n);
  const alvo = Math.min(mi, n.metades.length - 1);
  n = mostrar({ ...n, foco: alvo });
  return nova ? abrirNova(n, r, alvo) : navegar(n, r);
}

/** Uma aba que volta de uma janela destacada: no painel `mi` (esquerda/direita), antes de `antes` (a aba que estava
 *  logo depois dela), se ainda existe; senão, no fim. */
export function devolverNa(e: EstadoPainel, r: Rota, mi: number, antes?: string): EstadoPainel {
  const n = abrirNaMetade(e, r, mi, true);
  const m = n.metades[n.foco];
  const nova = m?.ativa;
  if (!nova || !antes || !m.janelas.some((x) => x.id === antes)) return n;
  return mover(n, nova, n.foco, antes);
}

/** Fecha janelas da metade com o foco (ou `mi`): "atual", "todas" ou as que têm `texto` no título. */
export function fecharJanelas(e: EstadoPainel, qual: string, mi = e.foco): EstadoPainel {
  const m = e.metades[mi];
  if (!m) return e;
  // a fixada só o Paulo fecha (o agente e o "fechar todas" passam por cima)
  const livre = (id: string) => !acharJanela(e, id)?.j.fixada;
  // o id exato de uma janela (o "estado" da tela mostra) fecha só ela, em qualquer metade
  if (acharJanela(e, qual)) return livre(qual) ? fechar(e, qual) : e;
  const q = qual.toLowerCase();
  const ids = q === "atual" ? (m.ativa ? [m.ativa] : []) : q === "todas" ? m.janelas.map((j) => j.id)
    : e.metades.flatMap((x) => x.janelas).filter((j) => (j.titulo ?? "").toLowerCase().includes(q)).map((j) => j.id);
  return ids.filter(livre).reduce((s, id) => fechar(s, id), e);
}

/** A janela que já mostra `r` (o mesmo arquivo, o mesmo documento...), para não abrir a mesma coisa duas vezes. */
export function janelaCom(e: EstadoPainel, r: Rota): { mi: number; j: Janela } | null {
  const norm = (c: string) => c.replaceAll("\\", "/").toLowerCase();
  const igual = (x: Rota) =>
    r.v === "arquivos" && r.arquivo
      ? x.v === "arquivos" && !!x.arquivo && norm(x.arquivo) === norm(r.arquivo)
      : r.v === "tela"
        ? x.v === "tela" && x.peer === r.peer
        : chaveRota(x) === chaveRota(r);
  for (let mi = 0; mi < e.metades.length; mi++) {
    const j = e.metades[mi].janelas.find((x) => igual(rotaDe(x)));
    if (j) return { mi, j };
  }
  return null;
}

/** Vai para `r` na janela ativa (ou abre uma, se não há, ou se a ativa é terminal/arquivos). */
export function navegar(e: EstadoPainel, r: Rota): EstadoPainel {
  const a = janelaAtiva(e);
  if (!a || a.fixada || fixa(rotaDe(a)) || fixa(r)) return abrirNova(e, r);
  return irNaJanela(e, a.id, r);
}

export function irNaJanela(e: EstadoPainel, id: string, r: Rota): EstadoPainel {
  return trocarJanela(e, id, (j) => {
    if (JSON.stringify(rotaDe(j)) === JSON.stringify(r)) return j;
    const hist = [...j.hist.slice(0, j.pos + 1), r].slice(-50);
    return { ...j, hist, pos: hist.length - 1 };
  });
}

/** Troca a rota atual sem criar passo no histórico (ex.: "início" que vira a primeira visão). */
export function substituir(e: EstadoPainel, id: string, r: Rota): EstadoPainel {
  return trocarJanela(e, id, (j) => ({ ...j, hist: j.hist.map((x, i) => (i === j.pos ? r : x)) }));
}

export function irParaPasso(e: EstadoPainel, id: string, pos: number): EstadoPainel {
  // fixada não anda no histórico (nada troca o que ela mostra)
  return trocarJanela(e, id, (j) => (j.fixada ? j : { ...j, pos: Math.max(0, Math.min(j.hist.length - 1, pos)) }));
}

export function ativar(e: EstadoPainel, mi: number, id: string): EstadoPainel {
  // com o expandido ligado, a janela que ganha o foco é que fica grande (o modo não desliga)
  return seguirFoco(mostrar({ ...trocarMetade(e, mi, (m) => ({ ...m, ativa: id })), foco: mi }));
}

/** Muda o foco de metade (a direita escondida volta). */
export function focar(e: EstadoPainel, mi: number): EstadoPainel {
  if (mi >= e.metades.length) return e;
  return seguirFoco(mostrar({ ...e, foco: mi }));
}

/** Expandir (duplo clique, Ctrl+Alt+Shift+J): liga o modo expandido na janela com foco; ligado, desliga. */
export function alternarExpandida(e: EstadoPainel, id = janelaAtiva(e)?.id): EstadoPainel {
  if (e.expandida) return { ...e, expandida: null };
  if (!id) return e;
  return { ...e, expandida: id };
}

/** Fecha a janela. A metade fica aberta mesmo vazia (só o "juntar" tira uma metade). */
export function fechar(e: EstadoPainel, id: string): EstadoPainel {
  const achada = acharJanela(e, id);
  if (!achada) return e;
  const { mi } = achada;
  const depois = trocarMetade(e, mi, (m) => {
    const i = m.janelas.findIndex((j) => j.id === id);
    const janelas = m.janelas.filter((j) => j.id !== id);
    // a que vinha empilhada embaixo da fechada não sobe para a coluna de outra
    if (janelas[i] && i === 0) janelas[i] = { ...janelas[i], empilhada: false };
    const ativa = m.ativa === id ? janelas[Math.min(i, janelas.length - 1)]?.id ?? null : m.ativa;
    return { ...m, janelas, ativa };
  });
  // se havia mais de um painel e este ficou vazio, fecha o painel junto automaticamente
  if (depois.metades.length > 1 && depois.metades[mi]?.janelas.length === 0) {
    return fecharGrupo(depois, mi);
  }
  // fechar a expandida passa o expandido para a que fica com o foco
  return seguirFoco(depois);
}

/** Um grupo novo, vazio, numa coluna à direita do painel inteiro (com o foco). */
export function novoAoLado(e: EstadoPainel): EstadoPainel {
  const n0 = normalizar(e);
  const g = novoGrupo(n0.metades[0]?.modo ?? "abas");
  const n = normalizar({ ...n0, metades: [...n0.metades, g], arranjo: colocar(arranjoDe(n0), g.id!, "dir") });
  return { ...n, foco: n.metades.findIndex((m) => m.id === g.id) };
}

/** Divide o grupo `mi` (padrão: o do foco) e põe um grupo novo, vazio, ao lado dele (`lado`), com o foco. */
export function dividirAqui(e: EstadoPainel, mi = e.foco, lado: Lado = "dir"): EstadoPainel {
  const n0 = normalizar(e);
  const alvo = n0.metades[mi];
  if (!alvo) return e;
  const g = novoGrupo(alvo.modo);
  const n = normalizar({ ...n0, metades: [...n0.metades, g], arranjo: dividirGrupo(arranjoDe(n0), alvo.id!, g.id!, lado) });
  return seguirFoco({ ...n, foco: n.metades.findIndex((m) => m.id === g.id) });
}

/** Ctrl+\: com um grupo só, divide (o novo nasce vazio, à direita). Com mais, **esconde** todos menos o painel 0
 *  (as janelas ficam lá, intactas) ou mostra de novo como estava. Juntar de verdade é `juntar`, só pelo menu. */
export function dividir(e: EstadoPainel): EstadoPainel {
  if (e.metades.length > 1) {
    const esconder = !haEscondidos(e);
    const metades = e.metades.map((m, i) => (i > 0 ? { ...m, escondida: esconder } : m));
    return seguirFoco({ ...e, metades, foco: esconder ? 0 : e.foco });
  }
  return novoAoLado(e);
}

/** Junta tudo no grupo `mi` (padrão: o 0): as janelas dos outros vêm para ele, menos as que mostram o mesmo que uma
 *  que já está lá. */
export function juntar(e: EstadoPainel, mi = 0): EstadoPainel {
  if (e.metades.length < 2) return e;
  const a = e.metades[mi] ?? e.metades[0];
  const ja = new Set(a.janelas.map((j) => chaveRota(rotaDe(j))));
  const vem: Janela[] = [];
  for (const m of e.metades) {
    if (m === a) continue;
    for (const j of m.janelas) {
      const k = chaveRota(rotaDe(j));
      if (!ja.has(k)) { ja.add(k); vem.push({ ...j, empilhada: false }); }
    }
  }
  const outraAtiva = e.metades[e.foco] !== a ? e.metades[e.foco]?.ativa : null;
  const ativa = outraAtiva && vem.some((j) => j.id === outraAtiva) ? outraAtiva : a.ativa ?? vem[0]?.id ?? null;
  const unico = { ...a, janelas: [...a.janelas, ...vem], ativa, escondida: false };
  return normalizar({ ...e, metades: [unico], arranjo: { g: a.id! }, foco: 0, expandida: e.expandida ? ativa : null });
}

/** Muda a janela de lugar: para outra metade (no fim, ou antes de `antesDe`) ou dentro da mesma. */
export function mover(e: EstadoPainel, id: string, paraMi: number, antesDe?: string): EstadoPainel {
  const achada = acharJanela(e, id);
  if (!achada || id === antesDe) return e;
  const j = { ...achada.j, empilhada: false };
  if (paraMi >= e.metades.length) {
    const n = novoAoLado(e);
    return mover(n, id, n.foco, antesDe);
  }
  let metades = e.metades.map((m) => ({ ...m, janelas: m.janelas.filter((x) => x.id !== id) }));
  metades = metades.map((m, i) => {
    if (i !== paraMi) return { ...m, ativa: m.ativa === id ? m.janelas[0]?.id ?? null : m.ativa };
    const pos = antesDe ? m.janelas.findIndex((x) => x.id === antesDe) : -1;
    const janelas = pos < 0 ? [...m.janelas, j] : [...m.janelas.slice(0, pos), j, ...m.janelas.slice(pos)];
    return { ...m, janelas, ativa: id };
  });
  return mostrar({ ...e, metades, foco: paraMi });
}

/** Manda a janela para o painel seguinte (do último, para o primeiro; com um só, nasce um à direita). O de onde ela
 *  saiu, se ficou vazio, some. */
export function moverParaOutraMetade(e: EstadoPainel, id: string, mi: number): EstadoPainel {
  if (e.metades.length < 2) return soltar(e, id, { t: "borda", lado: "dir" });
  return limparVazio(mover(e, id, (mi + 1) % e.metades.length), mi, id);
}

/** Fecha as outras janelas da metade `mi`, deixando só `id` (que fica ativa). */
export function fecharOutras(e: EstadoPainel, id: string, mi: number): EstadoPainel {
  const m = e.metades[mi];
  if (!m) return e;
  return m.janelas.filter((j) => j.id !== id && !j.fixada).reduce((s, j) => fechar(s, j.id), ativar(e, mi, id));
}

/** Anda a janela uma posição para o lado dentro da metade. */
export function moverLado(e: EstadoPainel, id: string, passo: number): EstadoPainel {
  const achada = acharJanela(e, id);
  if (!achada) return e;
  return trocarMetade(e, achada.mi, (m) => {
    const i = m.janelas.findIndex((x) => x.id === id);
    const k = i + passo;
    if (k < 0 || k >= m.janelas.length) return m;
    const janelas = [...m.janelas];
    [janelas[i], janelas[k]] = [janelas[k], janelas[i]];
    if (janelas[0].empilhada) janelas[0] = { ...janelas[0], empilhada: false };
    return { ...m, janelas };
  });
}

/** Tile: a janela vira a principal. */
export function promover(e: EstadoPainel, id: string): EstadoPainel {
  const achada = acharJanela(e, id);
  if (!achada) return e;
  return trocarMetade(e, achada.mi, (m) => ({ ...m, janelas: [achada.j, ...m.janelas.filter((x) => x.id !== id)], ativa: id }));
}

/** Foco no painel seguinte à vista (do último, volta ao primeiro). */
export function focarProximoPainel(e: EstadoPainel): EstadoPainel {
  const n = e.metades.length;
  for (let k = 1; k < n; k++) {
    const mi = (e.foco + k) % n;
    if (!e.metades[mi].escondida) return focar(e, mi);
  }
  return e;
}

/** Foco na janela anterior/seguinte da metade com o foco. */
export function focarVizinha(e: EstadoPainel, passo: number): EstadoPainel {
  const m = e.metades[e.foco];
  if (!m?.janelas.length) return e;
  const i = m.janelas.findIndex((x) => x.id === m.ativa);
  const k = (i + passo + m.janelas.length) % m.janelas.length;
  return ativar(e, e.foco, m.janelas[k].id);
}

export const mudarModo = (e: EstadoPainel, mi: number, modo: Modo) => trocarMetade(e, mi, (m) => ({ ...m, modo }));
export const mudarProporcao = (e: EstadoPainel, mi: number, p: number) =>
  trocarMetade(e, mi, (m) => ({ ...m, proporcao: Math.min(0.8, Math.max(0.3, p)) }));
export const mudarLargura = (e: EstadoPainel, id: string, largura: number) => trocarJanela(e, id, (j) => ({ ...j, largura }));
/** Fita: a próxima largura da lista (1/2 → 1/3 → 1/4 → 1/1 → ...). */
export const proximaLargura = (e: EstadoPainel, id: string) =>
  trocarJanela(e, id, (j) => ({ ...j, largura: LARGURAS[(LARGURAS.indexOf(j.largura) + 1) % LARGURAS.length] }));
export function empilhar(e: EstadoPainel, id: string, sim: boolean): EstadoPainel {
  const achada = acharJanela(e, id);
  if (!achada || (sim && achada.mi >= 0 && e.metades[achada.mi].janelas[0].id === id)) return e;
  return trocarJanela(e, id, (j) => ({ ...j, empilhada: sim }));
}
/** Título da aba de terminal: o nome automático (`base`) e, se a pessoa deu um apelido, `base — apelido`. */
export function tituloDoTerminal(base: string, apelido?: string): string {
  const a = (apelido ?? "").trim();
  if (!a) return base;
  if (a.startsWith(`${base} — `) || a.startsWith(`${base} - `)) return a;
  return `${base} — ${a}`;
}

/** Dá (ou tira, se vazio) o apelido do terminal da janela: fica na rota, e o título da aba o acompanha. */
export function renomearTerminal(e: EstadoPainel, id: string, apelido: string): EstadoPainel {
  return trocarJanela(e, id, (j) => {
    const r = rotaDe(j);
    if (r.v !== "terminal") return j;
    const a = apelido.trim();
    const { apelido: _antigo, ...resto } = r;
    const nova: Rota = a ? { ...resto, apelido: a } : resto;
    const base = r.titulo ?? "terminal";
    const titulo = tituloDoTerminal(base, a);
    const hist = j.hist.map((x, i) => (i === j.pos ? nova : x));
    const rotulos = Object.fromEntries(Object.entries({ ...j.rotulos, [chaveRota(nova)]: titulo }).filter(([c]) => hist.some((x) => chaveRota(x) === c)));
    return { ...j, hist, titulo, rotulos };
  });
}
export const chaveRota = (r: Rota) => JSON.stringify(r);
export function rotular(e: EstadoPainel, id: string, d: Pick<Janela, "titulo" | "icone" | "tipo_id">): EstadoPainel {
  return trocarJanela(e, id, (j) => {
    const nome = `${d.icone ? d.icone + " " : ""}${d.titulo ?? ""}`;
    const k = chaveRota(rotaDe(j));
    if (j.titulo === d.titulo && j.icone === d.icone && j.tipo_id === d.tipo_id && j.rotulos?.[k] === nome) return j;
    // guarda só os rótulos de rotas que ainda estão no histórico
    const rotulos = Object.fromEntries(Object.entries({ ...j.rotulos, [k]: nome }).filter(([c]) => j.hist.some((r) => chaveRota(r) === c)));
    return { ...j, ...d, rotulos };
  });
}

// ---------- geometria das janelas dentro de um grupo ----------

export interface Lugar { id: string; mi: number; r: Retangulo; visivel: boolean; cabeca: boolean; coluna?: number }

/** Colunas da fita: cada uma com as janelas empilhadas nela e a largura da primeira. */
export function colunasDaFita(m: Metade): { ids: string[]; largura: number }[] {
  const cols: { ids: string[]; largura: number }[] = [];
  for (const j of m.janelas) {
    if (j.empilhada && cols.length) cols[cols.length - 1].ids.push(j.id);
    else cols.push({ ids: [j.id], largura: j.largura || 2 });
  }
  return cols;
}

/** Onde cada janela fica dentro do corpo da metade. `rolagem`: deslocamento da fita. */
export function arrumar(m: Metade, mi: number, corpo: Retangulo, rolagem: number, vao = 6, expandida?: string | null): Lugar[] {
  const n = m.janelas.length;
  if (!n) return [];
  if (m.modo === "abas" || n === 1) {
    return m.janelas.map((j) => ({ id: j.id, mi, r: corpo, visivel: j.id === m.ativa || n === 1, cabeca: m.modo !== "abas" }));
  }
  // expandida (tile e fita): ela com 85% à esquerda; as outras empilhadas, espremidas, no resto (à vista)
  const exp = expandida ? m.janelas.find((j) => j.id === expandida) : undefined;
  if (exp) {
    const we = Math.round(corpo.w * EXPANDIR);
    const resto = m.janelas.filter((j) => j.id !== exp.id);
    const h = (corpo.h - vao * (resto.length - 1)) / resto.length;
    return [
      { id: exp.id, mi, r: { x: corpo.x, y: corpo.y, w: we - vao / 2, h: corpo.h }, visivel: true, cabeca: true },
      ...resto.map((j, i) => ({
        id: j.id, mi, visivel: true, cabeca: true,
        r: { x: corpo.x + we + vao / 2, y: corpo.y + i * (h + vao), w: corpo.w - we - vao / 2, h },
      })),
    ];
  }
  if (m.modo === "tile") {
    const wp = Math.round(corpo.w * m.proporcao);
    const resto = m.janelas.slice(1);
    const h = (corpo.h - vao * (resto.length - 1)) / resto.length;
    return [
      { id: m.janelas[0].id, mi, r: { x: corpo.x, y: corpo.y, w: wp - vao / 2, h: corpo.h }, visivel: true, cabeca: true },
      ...resto.map((j, i) => ({
        id: j.id, mi, visivel: true, cabeca: true,
        r: { x: corpo.x + wp + vao / 2, y: corpo.y + i * (h + vao), w: corpo.w - wp - vao / 2, h },
      })),
    ];
  }
  const lugares: Lugar[] = [];
  let x = corpo.x - rolagem;
  colunasDaFita(m).forEach((c, ci) => {
    const w = corpo.w / c.largura;
    const h = (corpo.h - vao * (c.ids.length - 1)) / c.ids.length;
    c.ids.forEach((id, k) => {
      const r = { x: x + vao / 2, y: corpo.y + k * (h + vao), w: w - vao, h };
      lugares.push({ id, mi, r, visivel: r.x + r.w > corpo.x && r.x < corpo.x + corpo.w, cabeca: true, coluna: ci });
    });
    x += w;
  });
  return lugares;
}

/**
 * Fita: para onde rolar quando a janela `id` ganha o foco, como no Niri ("center-focused-column on-overflow"):
 * - já está inteira à vista: não mexe;
 * - cabe junto com a janela de antes (`anterior`): rola o mínimo para as duas ficarem à vista;
 * - não cabe: a coluna dela vem para o centro (a de antes fica pela metade dos lados, não some de repente).
 */
export function rolagemPara(m: Metade, largura: number, id: string | null, atual: number, anterior?: string | null): number {
  const cols = colunasDaFita(m);
  let x = 0;
  let total = 0;
  let alvo: { x: number; w: number } | null = null;
  let antes: { x: number; w: number } | null = null;
  for (const c of cols) {
    const w = largura / c.largura;
    if (id && c.ids.includes(id)) alvo = { x, w };
    if (anterior && c.ids.includes(anterior)) antes = { x, w };
    x += w;
    total = x;
  }
  const limitar = (r: number) => Math.max(0, Math.min(r, Math.max(0, total - largura)));
  const r = limitar(atual);
  if (!alvo) return r;
  const folga = 0.5;
  if (alvo.x >= r - folga && alvo.x + alvo.w <= r + largura + folga) return r;
  if (antes && antes !== alvo) {
    const ini = Math.min(antes.x, alvo.x);
    const fim = Math.max(antes.x + antes.w, alvo.x + alvo.w);
    if (fim - ini <= largura + folga) return limitar(alvo.x > antes.x ? fim - largura : ini);
  }
  return limitar(alvo.x - (largura - alvo.w) / 2);
}
