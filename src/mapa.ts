// Motor lógico puro dos Mapas do atelier (`*.map.json`, versão 1) e conversão JSON Canvas (`*.canvas`).
// Tudo aqui é função pura sem dependência de DOM ou React, fácil de testar e manter.

export type Lado = "top" | "right" | "bottom" | "left";
export type Ponta = "none" | "arrow";
export type EstiloLinha = "solid" | "dashed" | "dotted";
export type CurvaLinha = "curved" | "straight";
export type TipoNo = "text" | "group" | "file" | "doc" | "link" | "shape";
export type FormaTipo = "rect" | "rounded" | "ellipse" | "diamond" | "plain";
export type FormaPreenchimento = "soft" | "solid" | "none";

export interface NoBase {
  id: string;
  type: TipoNo;
  x: number;
  y: number;
  width: number;
  height: number;
  color?: string;
  [extra: string]: unknown;
}

export interface NoTexto extends NoBase {
  type: "text";
  text: string;
}

export interface NoGrupo extends NoBase {
  type: "group";
  label?: string;
  background?: string;
  backgroundStyle?: string;
}

export interface NoArquivo extends NoBase {
  type: "file";
  file: string;
  subpath?: string;
  label?: string;
}

export interface NoDoc extends NoBase {
  type: "doc";
  doc: string;
  label?: string;
}

export interface NoLink extends NoBase {
  type: "link";
  url: string;
  label?: string;
  text?: string;
}

export interface NoForma extends NoBase {
  type: "shape";
  shape?: FormaTipo;
  text?: string;
  fill?: FormaPreenchimento;
}

export type NoMapa = NoTexto | NoGrupo | NoArquivo | NoDoc | NoLink | NoForma;

export interface SetaMapa {
  id: string;
  fromNode: string;
  fromSide?: Lado;
  fromEnd?: Ponta;
  toNode: string;
  toSide?: Lado;
  toEnd?: Ponta;
  color?: string;
  label?: string;
  style?: EstiloLinha;
  width?: number;
  curve?: CurvaLinha;
  [extra: string]: unknown;
}

export interface Mapa {
  atelier?: "mapa";
  versao?: number;
  titulo?: string;
  nodes: NoMapa[];
  edges: SetaMapa[];
  [extra: string]: unknown;
}

export interface Viewport {
  tx: number;
  ty: number;
  z: number;
}

export interface Retangulo {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

export interface Ponto {
  x: number;
  y: number;
}

export const CORES_PALETA: { id: string; nome: string }[] = [
  { id: "1", nome: "Vermelho" },
  { id: "2", nome: "Laranja" },
  { id: "3", nome: "Amarelo" },
  { id: "4", nome: "Verde" },
  { id: "5", nome: "Ciano" },
  { id: "6", nome: "Roxo" },
];

export const LADOS: Lado[] = ["top", "right", "bottom", "left"];

const TIPOS_VALIDOS = new Set<string>(["text", "group", "file", "doc", "link", "shape"]);
const FORMAS_VALIDAS = new Set<string>(["rect", "rounded", "ellipse", "diamond", "plain"]);
const PREENCHIMENTOS_VALIDOS = new Set<string>(["soft", "solid", "none"]);
const LADOS_VALIDOS = new Set<string>(LADOS);
const PONTAS_VALIDAS = new Set<string>(["none", "arrow"]);
const ESTILOS_VALIDOS = new Set<string>(["solid", "dashed", "dotted"]);
const CURVAS_VALIDAS = new Set<string>(["curved", "straight"]);
const RE_HEX = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i;

export const ehMapa = (caminho: string) => /\.map\.json$/i.test(caminho);
export const ehCanvas = (caminho: string) => /\.canvas$/i.test(caminho);
export const ehCorPaleta = (c?: string) => !!c && /^[1-6]$/.test(c);
export const ehCorHex = (c?: string) => !!c && RE_HEX.test(c.trim());

export function mapaVazio(titulo?: string): Mapa {
  return {
    atelier: "mapa",
    versao: 1,
    ...(titulo?.trim() ? { titulo: titulo.trim() } : {}),
    nodes: [],
    edges: [],
  };
}

export function gerarId(prefixo: "n" | "e"): string {
  const bytes = new Uint8Array(4);
  if (typeof crypto !== "undefined" && crypto.getRandomValues) {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < 4; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `${prefixo}-${hex}`;
}

function numeroFinito(v: unknown, padrao: number): number {
  return typeof v === "number" && Number.isFinite(v) ? v : padrao;
}

function normalizarNo(bruto: unknown, indice: number, avisos: string[], vistos: Set<string>): NoMapa | null {
  if (!bruto || typeof bruto !== "object") {
    avisos.push(`O cartão ${indice + 1} é inválido e foi ignorado.`);
    return null;
  }
  const obj = { ...(bruto as Record<string, unknown>) };
  const id = typeof obj.id === "string" && obj.id.trim() ? obj.id : gerarId("n");
  if (vistos.has(id)) {
    avisos.push(`O id "${id}" se repete; só o primeiro cartão foi mantido.`);
    return null;
  }
  const tipo = typeof obj.type === "string" ? obj.type.trim() : "";
  if (!tipo) {
    avisos.push(`O cartão "${id}" não tem tipo e foi ignorado.`);
    return null;
  }
  vistos.add(id);

  if (!TIPOS_VALIDOS.has(tipo)) {
    avisos.push(`O cartão "${id}" tem tipo desconhecido ("${tipo}") e será preservado.`);
    const width = numeroFinito(obj.width, 280);
    const height = numeroFinito(obj.height, 140);
    return {
      ...obj,
      id,
      type: tipo,
      x: numeroFinito(obj.x, 0),
      y: numeroFinito(obj.y, 0),
      width: width > 0 ? width : 280,
      height: height > 0 ? height : 140,
    } as unknown as NoMapa;
  }

  const larguraPadrao = tipo === "group" ? 480 : tipo === "shape" ? 180 : 300;
  const alturaPadrao = tipo === "group" ? 320 : tipo === "shape" ? 100 : tipo === "link" ? 130 : 180;

  const width = numeroFinito(obj.width, larguraPadrao);
  const height = numeroFinito(obj.height, alturaPadrao);

  const base: Record<string, unknown> = {
    ...obj,
    id,
    type: tipo,
    x: numeroFinito(obj.x, 0),
    y: numeroFinito(obj.y, 0),
    width: width > 0 ? width : larguraPadrao,
    height: height > 0 ? height : alturaPadrao,
  };

  if (base.color != null && typeof base.color !== "string") delete base.color;
  if (tipo === "text" && typeof base.text !== "string") base.text = String(base.text ?? "");
  if (tipo === "file" && typeof base.file !== "string") base.file = String(base.file ?? "");
  if (tipo === "doc") {
    const cod = typeof base.doc === "string" ? base.doc.trim().replace(/^#/, "") : "";
    base.doc = cod;
  }
  if (tipo === "link" && typeof base.url !== "string") base.url = String(base.url ?? "");
  if (tipo === "shape") {
    if (base.shape != null && !FORMAS_VALIDAS.has(String(base.shape))) delete base.shape;
    if (base.fill != null && !PREENCHIMENTOS_VALIDOS.has(String(base.fill))) delete base.fill;
    if (base.text != null && typeof base.text !== "string") base.text = String(base.text);
  }

  return base as NoMapa;
}

function normalizarSeta(bruto: unknown, indice: number, avisos: string[], idsNos: Set<string>, vistos: Set<string>): SetaMapa | null {
  if (!bruto || typeof bruto !== "object") {
    avisos.push(`A seta ${indice + 1} é inválida e foi ignorada.`);
    return null;
  }
  const obj = { ...(bruto as Record<string, unknown>) };
  const id = typeof obj.id === "string" && obj.id.trim() ? obj.id : gerarId("e");
  if (vistos.has(id)) {
    avisos.push(`A seta "${id}" se repete; só a primeira foi mantida.`);
    return null;
  }
  const fromNode = typeof obj.fromNode === "string" ? obj.fromNode : "";
  const toNode = typeof obj.toNode === "string" ? obj.toNode : "";
  if (!idsNos.has(fromNode) || !idsNos.has(toNode)) {
    avisos.push(`A seta "${id}" aponta para um cartão inexistente e foi ignorada.`);
    return null;
  }
  vistos.add(id);

  const seta: Record<string, unknown> = {
    ...obj,
    id,
    fromNode,
    toNode,
  };
  if (seta.fromSide != null && !LADOS_VALIDOS.has(String(seta.fromSide))) delete seta.fromSide;
  if (seta.toSide != null && !LADOS_VALIDOS.has(String(seta.toSide))) delete seta.toSide;
  if (seta.fromEnd != null && !PONTAS_VALIDAS.has(String(seta.fromEnd))) delete seta.fromEnd;
  if (seta.toEnd != null && !PONTAS_VALIDAS.has(String(seta.toEnd))) delete seta.toEnd;
  if (seta.style != null && !ESTILOS_VALIDOS.has(String(seta.style))) delete seta.style;
  if (seta.curve != null && !CURVAS_VALIDAS.has(String(seta.curve))) delete seta.curve;
  if (seta.width != null) {
    const w = Number(seta.width);
    if (Number.isFinite(w) && w > 0) seta.width = w;
    else delete seta.width;
  }
  if (seta.color != null && typeof seta.color !== "string") delete seta.color;
  if (seta.label != null && typeof seta.label !== "string") seta.label = String(seta.label);

  return seta as SetaMapa;
}

/** Lê um arquivo `.map.json` (preservando campos extras desconhecidos). */
export function lerMapa(texto: string): { mapa: Mapa; avisos: string[] } {
  let bruto: unknown;
  try {
    bruto = JSON.parse(texto);
  } catch (e) {
    throw new Error(`O arquivo não é um JSON válido: ${(e as Error).message}`);
  }
  if (!bruto || typeof bruto !== "object" || Array.isArray(bruto)) {
    throw new Error("O arquivo do mapa precisa ser um objeto JSON.");
  }
  const obj = { ...(bruto as Record<string, unknown>) };
  const avisos: string[] = [];
  const nosBrutos = Array.isArray(obj.nodes) ? obj.nodes : [];
  const setasBrutas = Array.isArray(obj.edges) ? obj.edges : [];
  if (obj.nodes !== undefined && !Array.isArray(obj.nodes)) {
    avisos.push('O campo "nodes" não era uma lista e foi ignorado.');
  }
  if (obj.edges !== undefined && !Array.isArray(obj.edges)) {
    avisos.push('O campo "edges" não era uma lista e foi ignorado.');
  }

  const idsNos = new Set<string>();
  const nodes: NoMapa[] = [];
  for (let i = 0; i < nosBrutos.length; i++) {
    const no = normalizarNo(nosBrutos[i], i, avisos, idsNos);
    if (no) nodes.push(no);
  }

  const idsSetas = new Set<string>();
  const edges: SetaMapa[] = [];
  for (let i = 0; i < setasBrutas.length; i++) {
    const seta = normalizarSeta(setasBrutas[i], i, avisos, idsNos, idsSetas);
    if (seta) edges.push(seta);
  }

  const mapa: Mapa = {
    ...obj,
    atelier: "mapa",
    versao: typeof obj.versao === "number" ? obj.versao : 1,
    ...(typeof obj.titulo === "string" ? { titulo: obj.titulo } : {}),
    nodes,
    edges,
  };
  return { mapa, avisos };
}

/** Serializa o mapa em JSON formatado, preservando campos extras desconhecidos. */
export function escreverMapa(mapa: Mapa): string {
  const { atelier: _a, versao: _v, titulo, nodes, edges, ...extras } = mapa;
  const saida: Record<string, unknown> = {
    atelier: "mapa",
    versao: 1,
    ...(titulo != null && titulo !== "" ? { titulo } : {}),
    nodes,
    edges,
    ...extras,
  };
  return JSON.stringify(saida, null, 2) + "\n";
}

/** Converte um arquivo JSON Canvas 1.0 (`.canvas`) para o formato `.map.json` do atelier. */
export function converterCanvasParaMapa(textoCanvas: string, tituloPadrao?: string): { mapa: Mapa; avisos: string[] } {
  const { mapa, avisos } = lerMapa(textoCanvas);
  const titulo = mapa.titulo?.trim() || tituloPadrao?.trim();
  return {
    mapa: {
      ...mapa,
      atelier: "mapa",
      versao: 1,
      ...(titulo ? { titulo } : {}),
    },
    avisos,
  };
}

/** Exporta o mapa para JSON Canvas 1.0 puro (`{ nodes, edges }`). */
export function exportarParaCanvas(mapa: Mapa, titulosDoc?: Record<string, string>): string {
  const nodes = mapa.nodes.map((n) => {
    const base: Record<string, unknown> = {
      id: n.id,
      type: n.type,
      x: Math.round(n.x),
      y: Math.round(n.y),
      width: Math.round(n.width),
      height: Math.round(n.height),
    };
    if (n.color) base.color = n.color;

    if (n.type === "text") {
      base.text = n.text;
    } else if (n.type === "group") {
      if (n.label) base.label = n.label;
      if (n.background) base.background = n.background;
      if (n.backgroundStyle) base.backgroundStyle = n.backgroundStyle;
    } else if (n.type === "file") {
      base.file = n.file;
      if (n.subpath) base.subpath = n.subpath;
    } else if (n.type === "link") {
      base.url = n.url;
    } else if (n.type === "doc") {
      base.type = "text";
      const cod = n.doc.replace(/^#/, "");
      const rotulo = n.label?.trim() || titulosDoc?.[cod]?.trim() || `#${cod}`;
      base.text = `**${rotulo}**\n\natelier://doc/${cod}`;
    } else if (n.type === "shape") {
      base.type = "text";
      base.text = n.text ?? "";
    }
    return base;
  });

  const edges = mapa.edges.map((e) => {
    const saida: Record<string, unknown> = {
      id: e.id,
      fromNode: e.fromNode,
      toNode: e.toNode,
    };
    if (e.fromSide) saida.fromSide = e.fromSide;
    if (e.fromEnd) saida.fromEnd = e.fromEnd;
    if (e.toSide) saida.toSide = e.toSide;
    if (e.toEnd) saida.toEnd = e.toEnd;
    if (e.color) saida.color = e.color;
    if (e.label) saida.label = e.label;
    return saida;
  });

  return JSON.stringify({ nodes, edges }, null, 2) + "\n";
}

// ---------- 3-way merge ao vivo (colaboração com o agente via MCP) ----------

function assinatura(v: unknown): string {
  if (v === null || typeof v !== "object") return JSON.stringify(v);
  if (Array.isArray(v)) return `[${v.map(assinatura).join(",")}]`;
  const chaves = Object.keys(v as Record<string, unknown>).sort();
  return `{${chaves.map((k) => `${JSON.stringify(k)}:${assinatura((v as Record<string, unknown>)[k])}`).join(",")}}`;
}

function clonar<T>(x: T): T {
  return JSON.parse(JSON.stringify(x));
}

const CAMPOS_POS = new Set(["x", "y", "width", "height"]);
const CAMPOS_CONTEUDO = new Set(["text", "label", "url", "file", "subpath", "doc"]);

export interface OpcoesMergeMapa {
  /** Nós sendo arrastados/redimensionados: preserva x, y, width, height locais e aceita mudanças externas de conteúdo/cor. */
  ativosPosIds?: Set<string>;
  /** Nós ou setas em edição inline: preserva conteúdo local e aceita mudanças externas de posição/tamanho/cor. */
  ativosTextoIds?: Set<string>;
}

function camposProtegidosDe(id: string, ativosPosIds: Set<string>, ativosTextoIds: Set<string>): Set<string> | undefined {
  const pos = ativosPosIds.has(id);
  const txt = ativosTextoIds.has(id);
  if (!pos && !txt) return undefined;
  const s = new Set<string>();
  if (pos) CAMPOS_POS.forEach((k) => s.add(k));
  if (txt) CAMPOS_CONTEUDO.forEach((k) => s.add(k));
  return s;
}

function mesclarObjeto<T extends { id: string }>(
  base: T,
  local: T,
  externo: T,
  protegidos?: Set<string>,
): { resultado: T; veioDeFora: boolean } {
  const b = base as Record<string, unknown>;
  const l = local as Record<string, unknown>;
  const e = externo as Record<string, unknown>;
  const chaves = new Set([...Object.keys(b), ...Object.keys(l), ...Object.keys(e)]);
  const saida: Record<string, unknown> = {};
  let veioDeFora = false;

  for (const k of chaves) {
    if (protegidos?.has(k)) {
      if (k in l) saida[k] = clonar(l[k]);
      continue;
    }
    const sb = assinatura(b[k]);
    const sl = assinatura(l[k]);
    const se = assinatura(e[k]);
    if (sl === se) {
      if (k in l) saida[k] = clonar(l[k]);
    } else if (sl === sb && se !== sb) {
      if (k in e) saida[k] = clonar(e[k]);
      veioDeFora = true;
    } else {
      // alterado localmente (ou conflito no mesmo campo): preserva local
      if (k in l) saida[k] = clonar(l[k]);
    }
  }
  return { resultado: saida as T, veioDeFora };
}

function mesclarLista<T extends { id: string }>(
  base: T[],
  local: T[],
  externo: T[],
  ativosPosIds: Set<string>,
  ativosTextoIds: Set<string>,
): { lista: T[]; destaqueIds: string[]; mudou: boolean } {
  const mapaBase = new Map(base.map((x) => [x.id, x]));
  const mapaExterno = new Map(externo.map((x) => [x.id, x]));

  const saida: T[] = [];
  const destaqueIds: string[] = [];
  const tratados = new Set<string>();

  // 1. Percorre itens presentes em local (preservando ordem local)
  for (const itemLocal of local) {
    const id = itemLocal.id;
    tratados.add(id);
    const itemBase = mapaBase.get(id);
    const itemExt = mapaExterno.get(id);
    const protegidos = camposProtegidosDe(id, ativosPosIds, ativosTextoIds);

    if (itemExt) {
      const sl = assinatura(itemLocal);
      const se = assinatura(itemExt);
      if (sl === se) {
        saida.push(clonar(itemLocal));
      } else if (!itemBase) {
        // ambos criaram o mesmo id? preserva local
        saida.push(clonar(itemLocal));
      } else if (protegidos) {
        // mescla por campo protegendo apenas posição (arraste/redim) ou conteúdo (edição inline)
        const { resultado, veioDeFora } = mesclarObjeto(itemBase, itemLocal, itemExt, protegidos);
        saida.push(resultado);
        if (veioDeFora) destaqueIds.push(id);
      } else {
        const sb = assinatura(itemBase);
        if (sl === sb) {
          saida.push(clonar(itemExt));
          destaqueIds.push(id);
        } else if (se === sb) {
          saida.push(clonar(itemLocal));
        } else {
          const { resultado, veioDeFora } = mesclarObjeto(itemBase, itemLocal, itemExt);
          saida.push(resultado);
          if (veioDeFora) destaqueIds.push(id);
        }
      }
    } else {
      // ausente em externo: se está ativo localmente, nunca remove; se estava em base e local não alterou, foi removido pelo agente
      if (protegidos) {
        saida.push(clonar(itemLocal));
      } else if (itemBase && assinatura(itemLocal) === assinatura(itemBase)) {
        // removido externamente
      } else {
        // criado ou editado localmente
        saida.push(clonar(itemLocal));
      }
    }
  }

  // 2. Itens em externo que não estão em local
  for (const itemExt of externo) {
    const id = itemExt.id;
    if (tratados.has(id)) continue;
    if (ativosPosIds.has(id) || ativosTextoIds.has(id)) continue;
    const itemBase = mapaBase.get(id);
    if (!itemBase) {
      // adicionado externamente
      saida.push(clonar(itemExt));
      destaqueIds.push(id);
    } else if (assinatura(itemExt) !== assinatura(itemBase)) {
      // removido localmente, mas alterado externamente: traz de volta com destaque
      saida.push(clonar(itemExt));
      destaqueIds.push(id);
    }
    // caso contrário: removido localmente e inalterado externamente → permanece removido
  }

  const mudou = assinatura(saida) !== assinatura(local);
  return { lista: saida, destaqueIds, mudou };
}

/**
 * 3-way merge inteligente entre o estado `base` (último conhecido no disco),
 * o estado `local` (na tela) e o estado `externo` (escrito pelo agente).
 * `ativosPosIds` protege x/y/width/height (aceitando mudanças externas de conteúdo/cor);
 * `ativosTextoIds` protege conteúdo inline (aceitando mudanças externas de posição/tamanho/cor).
 */
export function juntarMapas(
  base: Mapa,
  local: Mapa,
  externo: Mapa,
  ativos: Set<string> | OpcoesMergeMapa = {},
): { mapa: Mapa; destaqueIds: string[]; mudou: boolean } {
  const ativosPosIds = ativos instanceof Set ? ativos : (ativos.ativosPosIds ?? new Set<string>());
  const ativosTextoIds = ativos instanceof Set ? ativos : (ativos.ativosTextoIds ?? new Set<string>());

  const nos = mesclarLista(base.nodes, local.nodes, externo.nodes, ativosPosIds, ativosTextoIds);
  const idsNosValidos = new Set(nos.lista.map((n) => n.id));
  const setas = mesclarLista(base.edges, local.edges, externo.edges, ativosPosIds, ativosTextoIds);
  const edgesFiltradas = setas.lista.filter((e) => idsNosValidos.has(e.fromNode) && idsNosValidos.has(e.toNode));

  const titulo =
    local.titulo === base.titulo && externo.titulo !== base.titulo
      ? externo.titulo
      : local.titulo;

  const mapa: Mapa = {
    ...externo,
    ...local,
    atelier: "mapa",
    versao: 1,
    ...(titulo != null && titulo !== "" ? { titulo } : {}),
    nodes: nos.lista,
    edges: edgesFiltradas,
  };
  if (titulo == null || titulo === "") delete mapa.titulo;

  const destaqueIds = [...nos.destaqueIds, ...setas.destaqueIds.filter((id) => edgesFiltradas.some((e) => e.id === id))];
  const mudou = nos.mudou || setas.mudou || titulo !== local.titulo || edgesFiltradas.length !== local.edges.length;

  return { mapa, destaqueIds, mudou };
}

// ---------- Geometria, setas, grupos e viewport culling ----------

export function centroDoNo(no: NoMapa): Ponto {
  return { x: no.x + no.width / 2, y: no.y + no.height / 2 };
}

export function pontoDoLado(no: NoMapa, lado: Lado): Ponto {
  switch (lado) {
    case "top": return { x: no.x + no.width / 2, y: no.y };
    case "right": return { x: no.x + no.width, y: no.y + no.height / 2 };
    case "bottom": return { x: no.x + no.width / 2, y: no.y + no.height };
    case "left": return { x: no.x, y: no.y + no.height / 2 };
  }
}

export function vetorDoLado(lado: Lado): Ponto {
  switch (lado) {
    case "top": return { x: 0, y: -1 };
    case "right": return { x: 1, y: 0 };
    case "bottom": return { x: 0, y: 1 };
    case "left": return { x: -1, y: 0 };
  }
}

export function ladoOposto(lado: Lado): Lado {
  switch (lado) {
    case "top": return "bottom";
    case "right": return "left";
    case "bottom": return "top";
    case "left": return "right";
  }
}

/** Escolhe o lado mais natural de `de` apontando na direção de `para`. */
export function ladoMaisProximo(de: NoMapa, para: NoMapa): Lado {
  const c1 = centroDoNo(de);
  const c2 = centroDoNo(para);
  const dx = c2.x - c1.x;
  const dy = c2.y - c1.y;
  // pondera pela proporção do cartão para evitar saltos bruscos em cartões largos
  const rx = Math.abs(dx) / Math.max(1, de.width);
  const ry = Math.abs(dy) / Math.max(1, de.height);
  if (rx >= ry) return dx >= 0 ? "right" : "left";
  return dy >= 0 ? "bottom" : "top";
}

/** Escolhe qual lado de um nó está mais perto de um ponto (x, y) no mundo. */
export function ladoMaisProximoDoPonto(no: NoMapa, p: Ponto): Lado {
  let melhor: Lado = "left";
  let menorDist = Infinity;
  for (const lado of LADOS) {
    const pt = pontoDoLado(no, lado);
    const d = Math.hypot(p.x - pt.x, p.y - pt.y);
    if (d < menorDist) {
      menorDist = d;
      melhor = lado;
    }
  }
  return melhor;
}

export interface GeometriaSeta {
  d: string;
  p1: Ponto;
  p2: Ponto;
  mx: number;
  my: number;
  angIni: number;
  angFim: number;
  fromSide: Lado;
  toSide: Lado;
  caixa: Retangulo;
}

export function caminhoSeta(de: NoMapa, para: NoMapa, seta: SetaMapa): GeometriaSeta {
  const fromSide = seta.fromSide ?? ladoMaisProximo(de, para);
  const toSide = seta.toSide ?? ladoMaisProximo(para, de);
  const mostrarFim = (seta.toEnd ?? "arrow") === "arrow";
  const mostrarIni = seta.fromEnd === "arrow";
  const n1 = vetorDoLado(fromSide);
  const n2 = vetorDoLado(toSide);
  const p1Base = pontoDoLado(de, fromSide);
  const p2Base = pontoDoLado(para, toSide);
  // Folga sutil de 2 px da borda do cartão quando há ponta de seta
  const folgaBorda = 2;
  const p1 = {
    x: p1Base.x + (mostrarIni ? n1.x * folgaBorda : 0),
    y: p1Base.y + (mostrarIni ? n1.y * folgaBorda : 0),
  };
  const p2 = {
    x: p2Base.x + (mostrarFim ? n2.x * folgaBorda : 0),
    y: p2Base.y + (mostrarFim ? n2.y * folgaBorda : 0),
  };

  if (seta.curve === "straight") {
    const mx = (p1.x + p2.x) / 2;
    const my = (p1.y + p2.y) / 2;
    const dist = Math.hypot(p2.x - p1.x, p2.y - p1.y);
    const angFim = Math.atan2(p2.y - p1.y, p2.x - p1.x);
    const angIni = Math.atan2(p1.y - p2.y, p1.x - p2.x);
    // Recua a extremidade do <path> ~7 px antes do vértice para o strokeLinecap não vazar atrás do triângulo
    const recuoIni = mostrarIni ? Math.min(7, dist * 0.35) : 0;
    const recuoFim = mostrarFim ? Math.min(7, dist * 0.35) : 0;
    const lp1 = { x: p1.x - Math.cos(angIni) * recuoIni, y: p1.y - Math.sin(angIni) * recuoIni };
    const lp2 = { x: p2.x - Math.cos(angFim) * recuoFim, y: p2.y - Math.sin(angFim) * recuoFim };
    const folga = 36;
    return {
      d: `M ${lp1.x} ${lp1.y} L ${lp2.x} ${lp2.y}`,
      p1,
      p2,
      mx,
      my,
      angIni,
      angFim,
      fromSide,
      toSide,
      caixa: {
        minX: Math.min(p1.x, p2.x) - folga,
        minY: Math.min(p1.y, p2.y) - folga,
        maxX: Math.max(p1.x, p2.x) + folga,
        maxY: Math.max(p1.y, p2.y) + folga,
      },
    };
  }

  const dist = Math.hypot(p2.x - p1.x, p2.y - p1.y);
  const c = Math.max(44, Math.min(220, dist * 0.42));
  const c1 = { x: p1.x + n1.x * c, y: p1.y + n1.y * c };
  const c2 = { x: p2.x + n2.x * c, y: p2.y + n2.y * c };

  // ponto médio da Bézier cúbica em t = 0.5
  const mx = 0.125 * p1.x + 0.375 * c1.x + 0.375 * c2.x + 0.125 * p2.x;
  const my = 0.125 * p1.y + 0.375 * c1.y + 0.375 * c2.y + 0.125 * p2.y;

  const dxFim = p2.x - c2.x;
  const dyFim = p2.y - c2.y;
  const angFim = Math.hypot(dxFim, dyFim) > 0.5 ? Math.atan2(dyFim, dxFim) : Math.atan2(p2.y - p1.y, p2.x - p1.x);

  const dxIni = p1.x - c1.x;
  const dyIni = p1.y - c1.y;
  const angIni = Math.hypot(dxIni, dyIni) > 0.5 ? Math.atan2(dyIni, dxIni) : Math.atan2(p1.y - p2.y, p1.x - p2.x);

  const recuoIni = mostrarIni ? 7 : 0;
  const recuoFim = mostrarFim ? 7 : 0;
  const lp1 = { x: p1.x - Math.cos(angIni) * recuoIni, y: p1.y - Math.sin(angIni) * recuoIni };
  const lp2 = { x: p2.x - Math.cos(angFim) * recuoFim, y: p2.y - Math.sin(angFim) * recuoFim };

  const folga = 36;
  return {
    d: `M ${lp1.x} ${lp1.y} C ${c1.x} ${c1.y}, ${c2.x} ${c2.y}, ${lp2.x} ${lp2.y}`,
    p1,
    p2,
    mx,
    my,
    angIni,
    angFim,
    fromSide,
    toSide,
    caixa: {
      minX: Math.min(p1.x, c1.x, c2.x, p2.x) - folga,
      minY: Math.min(p1.y, c1.y, c2.y, p2.y) - folga,
      maxX: Math.max(p1.x, c1.x, c2.x, p2.x) + folga,
      maxY: Math.max(p1.y, c1.y, c2.y, p2.y) + folga,
    },
  };
}

/** Caminho temporário enquanto o usuário puxa uma seta a partir de uma alça até o cursor. */
export function caminhoSetaLivre(p1: Ponto, lado1: Lado, p2: Ponto, lado2?: Lado): { d: string; angFim: number } {
  const n1 = vetorDoLado(lado1);
  const dist = Math.hypot(p2.x - p1.x, p2.y - p1.y);
  const c = Math.max(36, Math.min(180, dist * 0.42));
  const c1 = { x: p1.x + n1.x * c, y: p1.y + n1.y * c };
  const c2 = lado2
    ? (() => {
        const n2 = vetorDoLado(lado2);
        return { x: p2.x + n2.x * c, y: p2.y + n2.y * c };
      })()
    : { x: p2.x - (p2.x - c1.x) * 0.25, y: p2.y - (p2.y - c1.y) * 0.25 };

  const dx = p2.x - c2.x;
  const dy = p2.y - c2.y;
  const angFim = Math.hypot(dx, dy) > 0.5 ? Math.atan2(dy, dx) : Math.atan2(p2.y - p1.y, p2.x - p1.x);
  const recuo = Math.min(7, dist * 0.35);
  const lp2 = { x: p2.x - Math.cos(angFim) * recuo, y: p2.y - Math.sin(angFim) * recuo };
  return {
    d: `M ${p1.x} ${p1.y} C ${c1.x} ${c1.y}, ${c2.x} ${c2.y}, ${lp2.x} ${lp2.y}`,
    angFim,
  };
}

/** Pontos de um triângulo SVG (ponta de seta) com vértice em `(x, y)` apontando para `angulo`. */
export function pontosPontaSeta(x: number, y: number, angulo: number, tamanho = 10): string {
  const recuo = tamanho;
  const asa = tamanho * 0.48;
  const cos = Math.cos(angulo);
  const sin = Math.sin(angulo);
  const bx = x - cos * recuo;
  const by = y - sin * recuo;
  const p1x = bx - sin * asa;
  const p1y = by + cos * asa;
  const p2x = bx + sin * asa;
  const p2y = by - cos * asa;
  return `${x.toFixed(1)},${y.toFixed(1)} ${p1x.toFixed(1)},${p1y.toFixed(1)} ${p2x.toFixed(1)},${p2y.toFixed(1)}`;
}

/** Retorna os nós cujo centro geométrico está contido dentro do retângulo do grupo. */
export function nosDentroDoGrupo(grupo: NoMapa, todosNos: NoMapa[]): NoMapa[] {
  const x1 = grupo.x;
  const y1 = grupo.y;
  const x2 = grupo.x + grupo.width;
  const y2 = grupo.y + grupo.height;
  return todosNos.filter((n) => {
    if (n.id === grupo.id) return false;
    const cx = n.x + n.width / 2;
    const cy = n.y + n.height / 2;
    return cx >= x1 && cx <= x2 && cy >= y1 && cy <= y2;
  });
}

/** Retângulo do mundo visível na tela (expandido por `margem` em px de tela). */
export function retanguloVisivel(vp: Viewport, larguraTela: number, alturaTela: number, margem = 300): Retangulo {
  const z = vp.z || 1;
  return {
    minX: (-margem - vp.tx) / z,
    minY: (-margem - vp.ty) / z,
    maxX: (larguraTela + margem - vp.tx) / z,
    maxY: (alturaTela + margem - vp.ty) / z,
  };
}

export function intersectaRetangulo(a: Retangulo, b: Retangulo): boolean {
  return a.minX <= b.maxX && a.maxX >= b.minX && a.minY <= b.maxY && a.maxY >= b.minY;
}

export function retanguloDoNo(no: NoMapa): Retangulo {
  return { minX: no.x, minY: no.y, maxX: no.x + no.width, maxY: no.y + no.height };
}

export function filtrarNosVisiveis(nos: NoMapa[], visivel: Retangulo, sempreIncluir?: Set<string>): NoMapa[] {
  return nos.filter((n) => sempreIncluir?.has(n.id) || intersectaRetangulo(retanguloDoNo(n), visivel));
}

export function caixaDosNos(nos: NoMapa[]): Retangulo | null {
  if (!nos.length) return null;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const n of nos) {
    if (n.x < minX) minX = n.x;
    if (n.y < minY) minY = n.y;
    if (n.x + n.width > maxX) maxX = n.x + n.width;
    if (n.y + n.height > maxY) maxY = n.y + n.height;
  }
  return { minX, minY, maxX, maxY };
}

/** Calcula viewport ideal para enquadrar todos os nós na tela, reservando espaço para o dock inferior. */
export function viewportParaEnquadrar(
  nos: NoMapa[],
  largura: number,
  altura: number,
  margem = 52,
  margemInferior = 96,
): Viewport {
  const caixa = caixaDosNos(nos);
  if (!caixa || largura <= 0 || altura <= 0) return { tx: 40, ty: 40, z: 1 };
  const w = Math.max(1, caixa.maxX - caixa.minX);
  const h = Math.max(1, caixa.maxY - caixa.minY);
  const dispW = Math.max(80, largura - margem * 2);
  const dispH = Math.max(80, altura - margem - margemInferior);
  const z = Math.max(0.15, Math.min(1.2, Math.min(dispW / w, dispH / h)));
  const cx = (caixa.minX + caixa.maxX) / 2;
  const cy = (caixa.minY + caixa.maxY) / 2;
  const centroY = margem + dispH / 2;
  return {
    tx: largura / 2 - cx * z,
    ty: centroY - cy * z,
    z,
  };
}

// ---------- Caminhos de arquivo (relativo à pasta do mapa) ----------

export function pastaDoArquivo(c: string): string {
  const i = Math.max(c.lastIndexOf("\\"), c.lastIndexOf("/"));
  return i >= 0 ? c.slice(0, i) : "";
}

export function nomeDoArquivo(c: string): string {
  return c.split(/[\\/]/).filter(Boolean).pop() ?? c;
}

export function juntarCaminho(pasta: string, rel: string): string {
  if (/^([a-z]:[\\/]|[\\/]{1,2})/i.test(rel)) return rel;
  const sep = pasta.includes("\\") ? "\\" : "/";
  const partes = pasta.split(/[\\/]/);
  for (const p of rel.split(/[\\/]/)) {
    if (!p || p === ".") continue;
    if (p === "..") {
      if (partes.length > 1) partes.pop();
    } else {
      partes.push(p);
    }
  }
  return partes.join(sep);
}

/** Caminho de `para` relativo à pasta `de` (com "/"), ou absoluto se estiver em outro disco. */
export function caminhoRelativo(de: string, para: string): string {
  const a = de.split(/[\\/]/).filter(Boolean);
  const b = para.split(/[\\/]/).filter(Boolean);
  if (!a.length || !b.length || a[0].toLowerCase() !== b[0].toLowerCase()) return para;
  let i = 0;
  while (i < a.length && i < b.length && a[i].toLowerCase() === b[i].toLowerCase()) i++;
  return [...a.slice(i).map(() => ".."), ...b.slice(i)].join("/");
}

export function extensaoDoArquivo(c: string): string {
  const nome = nomeDoArquivo(c);
  const i = nome.lastIndexOf(".");
  return i > 0 ? nome.slice(i + 1).toLowerCase() : "";
}

export const ehImagemArquivo = (c: string) =>
  ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif"].includes(extensaoDoArquivo(c));

export const ehMarkdownArquivo = (c: string) =>
  ["md", "markdown"].includes(extensaoDoArquivo(c));

export const ehTextoPrevia = (c: string) =>
  [
    "md", "markdown", "txt", "json", "yaml", "yml", "toml", "csv",
    "ts", "tsx", "js", "jsx", "rs", "py", "sql", "mmd", "log",
    "html", "css", "sh", "bash", "xml", "ini", "env",
  ].includes(extensaoDoArquivo(c));

export function dominioDaUrl(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./i, "");
  } catch {
    return url;
  }
}

export function textoPesquisavelDoNo(no: NoMapa, titulosDoc?: Record<string, string>): string {
  switch (no.type) {
    case "text": return no.text;
    case "group": return no.label ?? "";
    case "file": return [no.label ?? "", no.file, nomeDoArquivo(no.file)].join(" ");
    case "doc": return [no.label ?? "", no.doc, `#${no.doc}`, titulosDoc?.[no.doc] ?? ""].join(" ");
    case "link": return [no.label ?? "", no.url, no.text ?? ""].join(" ");
    case "shape": return no.text ?? "";
    default: return "";
  }
}

// ---------- Alinhamento à grade (20 px) e guias magnéticas com vizinhos ----------

export const PASSO_GRADE = 20;
export const LIMIAR_GUIA = 7;

export interface GuiaAlinhamento {
  eixo: "x" | "y";
  pos: number;
  de: number;
  ate: number;
}

export function encaixarNaGrade(valor: number, passo = PASSO_GRADE): number {
  return Math.round(valor / passo) * passo;
}

function referenciasNoX(no: { x: number; width: number }): [number, number, number] {
  return [no.x, no.x + no.width / 2, no.x + no.width];
}

function referenciasNoY(no: { y: number; height: number }): [number, number, number] {
  return [no.y, no.y + no.height / 2, no.y + no.height];
}

/**
 * Calcula ajuste (dx, dy) e guias visuais ao arrastar uma caixa (nó único ou seleção múltipla)
 * comparando bordas/centros com os demais nós visíveis e fazendo fallback para a grade de 20 px.
 */
export function calcularEncaixeArraste(
  caixaMovel: Retangulo,
  vizinhos: NoMapa[],
  passo = PASSO_GRADE,
  limiar = LIMIAR_GUIA,
): { dx: number; dy: number; guias: GuiaAlinhamento[] } {
  const movX = [caixaMovel.minX, (caixaMovel.minX + caixaMovel.maxX) / 2, caixaMovel.maxX];
  const movY = [caixaMovel.minY, (caixaMovel.minY + caixaMovel.maxY) / 2, caixaMovel.maxY];

  let melhorDx = 0;
  let menorDistX = limiar + 0.001;
  let encaixouX = false;

  for (const v of vizinhos) {
    const alvos = referenciasNoX(v);
    for (const mx of movX) {
      for (const ax of alvos) {
        const d = Math.abs(ax - mx);
        if (d < menorDistX) {
          menorDistX = d;
          melhorDx = ax - mx;
          encaixouX = true;
        }
      }
    }
  }
  if (!encaixouX) {
    melhorDx = encaixarNaGrade(caixaMovel.minX, passo) - caixaMovel.minX;
  }

  let melhorDy = 0;
  let menorDistY = limiar + 0.001;
  let encaixouY = false;

  for (const v of vizinhos) {
    const alvos = referenciasNoY(v);
    for (const my of movY) {
      for (const ay of alvos) {
        const d = Math.abs(ay - my);
        if (d < menorDistY) {
          menorDistY = d;
          melhorDy = ay - my;
          encaixouY = true;
        }
      }
    }
  }
  if (!encaixouY) {
    melhorDy = encaixarNaGrade(caixaMovel.minY, passo) - caixaMovel.minY;
  }

  const finalMinX = caixaMovel.minX + melhorDx;
  const finalMaxX = caixaMovel.maxX + melhorDx;
  const finalMinY = caixaMovel.minY + melhorDy;
  const finalMaxY = caixaMovel.maxY + melhorDy;
  const guias: GuiaAlinhamento[] = [];
  const folga = 14;

  if (encaixouX) {
    const refsFinaisX = [finalMinX, (finalMinX + finalMaxX) / 2, finalMaxX];
    const porPos = new Map<number, { de: number; ate: number }>();
    for (const rx of refsFinaisX) {
      for (const v of vizinhos) {
        const alvos = referenciasNoX(v);
        if (alvos.some((ax) => Math.abs(ax - rx) < 0.6)) {
          const chave = Math.round(rx * 2) / 2;
          const prev = porPos.get(chave);
          const de = Math.min(finalMinY, v.y) - folga;
          const ate = Math.max(finalMaxY, v.y + v.height) + folga;
          porPos.set(chave, prev ? { de: Math.min(prev.de, de), ate: Math.max(prev.ate, ate) } : { de, ate });
        }
      }
    }
    for (const [pos, seg] of porPos) {
      guias.push({ eixo: "x", pos, de: seg.de, ate: seg.ate });
    }
  }

  if (encaixouY) {
    const refsFinaisY = [finalMinY, (finalMinY + finalMaxY) / 2, finalMaxY];
    const porPos = new Map<number, { de: number; ate: number }>();
    for (const ry of refsFinaisY) {
      for (const v of vizinhos) {
        const alvos = referenciasNoY(v);
        if (alvos.some((ay) => Math.abs(ay - ry) < 0.6)) {
          const chave = Math.round(ry * 2) / 2;
          const prev = porPos.get(chave);
          const de = Math.min(finalMinX, v.x) - folga;
          const ate = Math.max(finalMaxX, v.x + v.width) + folga;
          porPos.set(chave, prev ? { de: Math.min(prev.de, de), ate: Math.max(prev.ate, ate) } : { de, ate });
        }
      }
    }
    for (const [pos, seg] of porPos) {
      guias.push({ eixo: "y", pos, de: seg.de, ate: seg.ate });
    }
  }

  return { dx: melhorDx, dy: melhorDy, guias };
}

/**
 * Calcula ajuste de redimensionamento nas bordas ativas (`dir`) com guias magnéticas e grade de 20 px.
 */
export function calcularEncaixeRedim(
  rect: { x: number; y: number; width: number; height: number },
  dir: string,
  vizinhos: NoMapa[],
  minW: number,
  minH: number,
  passo = PASSO_GRADE,
  limiar = LIMIAR_GUIA,
): { x: number; y: number; width: number; height: number; guias: GuiaAlinhamento[] } {
  let { x, y, width, height } = rect;
  const guias: GuiaAlinhamento[] = [];
  const folga = 14;
  let encaixouPosX: number | null = null;
  let encaixouPosY: number | null = null;

  const tentarBordaX = (valor: number): { valor: number; encaixou: boolean } => {
    let melhor = valor;
    let menor = limiar + 0.001;
    let ok = false;
    for (const v of vizinhos) {
      for (const ax of referenciasNoX(v)) {
        const d = Math.abs(ax - valor);
        if (d < menor) {
          menor = d;
          melhor = ax;
          ok = true;
        }
      }
    }
    return ok ? { valor: melhor, encaixou: true } : { valor: encaixarNaGrade(valor, passo), encaixou: false };
  };

  const tentarBordaY = (valor: number): { valor: number; encaixou: boolean } => {
    let melhor = valor;
    let menor = limiar + 0.001;
    let ok = false;
    for (const v of vizinhos) {
      for (const ay of referenciasNoY(v)) {
        const d = Math.abs(ay - valor);
        if (d < menor) {
          menor = d;
          melhor = ay;
          ok = true;
        }
      }
    }
    return ok ? { valor: melhor, encaixou: true } : { valor: encaixarNaGrade(valor, passo), encaixou: false };
  };

  if (dir.includes("e")) {
    const r = tentarBordaX(x + width);
    const nw = Math.max(minW, Math.round(r.valor - x));
    if (r.encaixou && Math.abs(x + nw - r.valor) < 1) encaixouPosX = r.valor;
    width = nw;
  } else if (dir.includes("w")) {
    const direita = x + width;
    const r = tentarBordaX(x);
    const nx = Math.min(direita - minW, Math.round(r.valor));
    if (r.encaixou && Math.abs(nx - r.valor) < 1) encaixouPosX = r.valor;
    x = nx;
    width = direita - x;
  }

  if (dir.includes("s")) {
    const r = tentarBordaY(y + height);
    const nh = Math.max(minH, Math.round(r.valor - y));
    if (r.encaixou && Math.abs(y + nh - r.valor) < 1) encaixouPosY = r.valor;
    height = nh;
  } else if (dir.includes("n")) {
    const fundo = y + height;
    const r = tentarBordaY(y);
    const ny = Math.min(fundo - minH, Math.round(r.valor));
    if (r.encaixou && Math.abs(ny - r.valor) < 1) encaixouPosY = r.valor;
    y = ny;
    height = fundo - y;
  }

  if (encaixouPosX != null) {
    let de = y - folga;
    let ate = y + height + folga;
    for (const v of vizinhos) {
      if (referenciasNoX(v).some((ax) => Math.abs(ax - encaixouPosX!) < 0.6)) {
        de = Math.min(de, v.y - folga);
        ate = Math.max(ate, v.y + v.height + folga);
      }
    }
    guias.push({ eixo: "x", pos: encaixouPosX, de, ate });
  }

  if (encaixouPosY != null) {
    let de = x - folga;
    let ate = x + width + folga;
    for (const v of vizinhos) {
      if (referenciasNoY(v).some((ay) => Math.abs(ay - encaixouPosY!) < 0.6)) {
        de = Math.min(de, v.x - folga);
        ate = Math.max(ate, v.x + v.width + folga);
      }
    }
    guias.push({ eixo: "y", pos: encaixouPosY, de, ate });
  }

  return { x, y, width, height, guias };
}

// ---------- Classificação inteligente de conteúdo colado (Ctrl+V) ----------

export type ColagemInterpretada =
  | { tipo: "link"; url: string }
  | { tipo: "doc"; codigo: string }
  | { tipo: "file"; caminho: string }
  | { tipo: "text"; texto: string };

function normalizarCaminhoFileUri(bruto: string): string {
  let sem = bruto.replace(/^file:\/\//i, "");
  try { sem = decodeURIComponent(sem); } catch { /* mantém bruto se % inválido */ }
  // file:///C:/... no Windows → C:/...
  if (/^\/[a-z]:[\\/]/i.test(sem)) sem = sem.slice(1);
  return sem;
}

function dentroDaPasta(pasta: string, abs: string): boolean {
  const p = pasta.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
  const a = abs.replace(/\\/g, "/").toLowerCase();
  return !!p && a.startsWith(p + "/");
}

/** Classifica texto colado do sistema operacional para decidir que cartão criar no mapa. */
export function interpretarTextoColado(textoBruto: string, pastaMapa: string): ColagemInterpretada | null {
  const limpo = textoBruto.trim();
  if (!limpo) return null;

  const umaLinha = !/[\r\n]/.test(limpo);

  if (umaLinha) {
    // 1. URL web (http, https, ftp)
    if (/^(https?|ftp):\/\/\S+$/i.test(limpo)) {
      return { tipo: "link", url: limpo };
    }

    // 2. Documento do atelier (`atelier://doc/<código>` ou `#a3f9c21` de 7 hex)
    const mAtelier = limpo.match(/^atelier:\/\/doc\/#?([a-z0-9]{4,16})$/i);
    if (mAtelier) {
      return { tipo: "doc", codigo: mAtelier[1].toLowerCase() };
    }
    const mCod = limpo.match(/^#([0-9a-f]{7})$/i);
    if (mCod) {
      return { tipo: "doc", codigo: mCod[1].toLowerCase() };
    }

    // 3. Caminho de arquivo local (`file:///...`, `/caminho/...`, `C:\...`, `\\servidor\...`)
    if (/^(file:\/\/\/|\/[^\s]|\/.+|[a-z]:[\\/]|\\\\)/i.test(limpo)) {
      const ehFileUri = /^file:\/\//i.test(limpo);
      const ehWin = /^[a-z]:[\\/]|^\\\\/i.test(limpo);
      let ehUnix = false;
      if (limpo.startsWith("/") && !limpo.startsWith("//")) {
        const partes = limpo.split("/").filter(Boolean);
        const ultimo = partes[partes.length - 1] ?? "";
        const temExt = /\.[a-z0-9]{1,8}$/i.test(ultimo);
        // Exige pelo menos 2 segmentos (/pasta/arquivo) ou extensão real (/arquivo.md), evitando frases soltas
        ehUnix = partes.length >= 2 || (partes.length === 1 && temExt);
      }
      if (ehFileUri || ehWin || ehUnix) {
        const abs = ehFileUri ? normalizarCaminhoFileUri(limpo) : limpo;
        const caminhoFinal = dentroDaPasta(pastaMapa, abs) ? caminhoRelativo(pastaMapa, abs) : abs;
        return { tipo: "file", caminho: caminhoFinal };
      }
    }
  }

  return { tipo: "text", texto: textoBruto };
}
