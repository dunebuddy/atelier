// Desenha o programa que o agente passou à ferramenta `mostrar` (linguagem.ts) com os componentes do atelier. Vale
// para o que o manual ensina (mcp/src/componentes.md) e para os nomes que saíram dele, que as conversas antigas têm.
// Carregado só quando aparece.
import { Component, useState, type ReactNode } from "react";
import { FileCode, FileSpreadsheet, FileText, Image as IconeDeImagem, ListChecks } from "lucide-react";
import { api, CORES, opcoesDe, propsDoTipo, urlDaImagem, caminhoLocal, type Cor, type Esquema } from "../../../api";
import { useResumos } from "../../../resumos";
import { abrir } from "../../../ui";
import { abrirArquivo, clicarNoMarkdown } from "../Markdown";
import { eElemento, lerPrograma, type Elemento, type Valor } from "./linguagem";
import { Abas } from "./Abas";
import { Agenda, type Compromisso } from "./Agenda";
import { AntesDepois } from "./AntesDepois";
import { Calor } from "./Calor";
import { Comparacao } from "./Comparacao";
import { Diagrama } from "./Diagrama";
import { Audio, Video, type Marca } from "./Midia";
import { Desenho as DesenhoSvg, Simulador } from "./Molduras";
import { Prioridade } from "./Prioridade";
import { Rascunho } from "./Rascunho";
import { Aviso, type TomAviso } from "./Aviso";
import { Botao, Botoes, type TipoBotao } from "./Botao";
import { Cartao, Divisoria, type Fonte } from "./Cartao";
import { Codigo } from "./Codigo";
import { Entrada } from "./Entrada";
import { Etiqueta, Etiquetas, type DadosEtiqueta } from "./Etiquetas";
import { Formulario, type BotaoDoForm, type DadosCampo, type Regras, type Valores } from "./Formulario";
import { Guia } from "./Guia";
import { Icone } from "./Icone";
import { Imagens } from "./Imagens";
import { imagemExterna } from "./urlImagem";
import { Indicadores, type Indicador } from "./Indicadores";
import { LinhaDoTempo } from "./LinhaDoTempo";
import { ListaClicavel, Sugestoes } from "./ListaClicavel";
import { NomeValor, type Par } from "./NomeValor";
import { Progresso } from "./Progresso";
import { Referencias, type DadosReferencia } from "./Referencia";
import { Secoes } from "./Secoes";
import { Tabela, type Coluna } from "./Tabela";
import { Texto } from "./Texto";
import { numero } from "./formato";
import { Barras } from "./graficos/Barras";
import { Dispersao } from "./graficos/Dispersao";
import { Linhas } from "./graficos/Linhas";
import { Partes } from "./graficos/Partes";

// ---------- ler os argumentos (o agente pode errar o tipo) ----------

const lista = (v: Valor | undefined): Valor[] => (Array.isArray(v) ? v : v == null ? [] : [v]);
const elementos = (v: Valor | undefined): Elemento[] => (lista(v).flat(8) as Valor[]).filter(eElemento);
const opcional = (v: Valor | undefined) => (typeof v === "string" && v ? v : typeof v === "number" ? String(v) : undefined);
const objeto = (v: Valor | undefined): Record<string, Valor> => (v && typeof v === "object" && !Array.isArray(v) && !eElemento(v) ? v : {});

/** O texto de um valor; de um componente, o que se lê nele. */
function txt(v: Valor | undefined): string {
  if (v == null) return "";
  if (Array.isArray(v)) return v.map(txt).filter(Boolean).join(", ");
  if (eElemento(v)) {
    if (v.tipo === "Text" || v.tipo === "BoldText") return txt(dadosDoTexto(v).valor);
    if (v.tipo === "IconText") return txt(v.args[3]);
    return txt(v.args[0]);
  }
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}
function num(v: Valor | undefined): number | null {
  if (typeof v === "number") return Number.isFinite(v) ? v : null;
  if (typeof v !== "string") return null;
  const t = v.replace(/[^\d,.-]/g, "");
  const n = Number(t.includes(",") ? t.replace(/\./g, "").replace(",", ".") : t);
  return t && Number.isFinite(n) ? n : null;
}

/** `Text(variant?, value, subtext?, subtextVariant?)`: o primeiro é opcional, e às vezes não vem. */
function dadosDoTexto(e: Elemento) {
  const a = e.args[0] === "text" || e.args[0] === "number" || (e.args[0] == null && e.args.length > 1) ? e.args.slice(1) : e.args;
  return { valor: a[0], nota: opcional(a[1]), variacao: a[2] === "metric" };
}

interface Acao { mensagem?: string; contexto?: Valor; url?: string }
function acaoDe(v: Valor | undefined): Acao | null {
  if (!eElemento(v)) return null;
  if (v.tipo === "@ToAssistant") return { mensagem: txt(v.args[0]), contexto: v.args[1] };
  if (v.tipo === "@OpenUrl") return { url: txt(v.args[0]) };
  if (v.tipo === "Action") return elementos(v.args[0]).reduce<Acao>((r, x) => ({ ...r, ...acaoDe(x) }), {});
  return {};
}

const abrirSite = (url: string) => { if (/^https?:/i.test(url)) abrir({ v: "site", url }, true); };

// ---------- o que o Paulo faz ----------

/** O que fica gravado no componente depois que ele respondeu. */
export interface Gravado { escolha?: string; form?: string; campos?: Valores }

interface Contexto {
  quem: string;
  usado: boolean;
  gravado: Gravado;
  agir: (mensagem: string[], gravar: Gravado) => void;
}

/** Um botão, item de lista ou cartão clicado. */
function clicar(c: Contexto, rotulo: string, acao: Acao | null) {
  if (acao?.url) abrirSite(acao.url);
  // só abrir um endereço não é responder
  if (c.usado || (acao?.url && !acao.mensagem)) return;
  const linhas = [acao?.mensagem || rotulo || "Ok"];
  if (acao?.contexto != null) linhas.push(`(${JSON.stringify({ context: acao.contexto })})`);
  c.agir(linhas, { escolha: rotulo });
}

const respondido = (c: Contexto) => (!c.usado ? undefined : c.gravado.escolha ? `Respondido: ${c.gravado.escolha}` : "Respondido");

// ---------- campos e formulários ----------

const CAMPOS = new Set(["FormControl", "Input", "TextArea", "Select", "DatePicker", "Slider", "CheckBoxGroup", "RadioGroup", "SwitchGroup", "Chips", "OptionCards"]);

function regrasDe(v: Valor | undefined): Regras {
  const r = objeto(v);
  return {
    obrigatorio: !!r.required, email: !!r.email, endereco: !!r.url, numero: !!r.numeric || r.min != null || r.max != null,
    min: num(r.min) ?? undefined, max: num(r.max) ?? undefined,
    minLetras: num(r.minLength) ?? undefined, maxLetras: num(r.maxLength) ?? undefined, padrao: opcional(r.pattern),
  };
}

function campoDe(e: Elemento): DadosCampo | null {
  let rotulo: string | undefined, dica: string | undefined, x = e;
  if (e.tipo === "FormControl") {
    rotulo = opcional(e.args[0]);
    dica = opcional(e.args[2]);
    const dentro = elementos(e.args[1])[0];
    if (!dentro) return null;
    x = dentro;
  }
  const a = x.args;
  const nome = txt(a[0]) || rotulo || x.tipo;
  const base = { nome, rotulo: rotulo ?? nome, dica };
  const itens = (v: Valor | undefined) => elementos(v);
  switch (x.tipo) {
    case "Input": {
      const tipo = ["email", "password", "number", "url"].includes(a[2] as string) ? (a[2] as DadosCampo["entrada"]) : "text";
      const regras = regrasDe(a[3]);
      if (tipo === "email") regras.email = true;
      if (tipo === "url") regras.endereco = true;
      if (tipo === "number") regras.numero = true;
      return { ...base, tipo: "texto", entrada: tipo, exemplo: opcional(a[1]), regras, padrao: a[4] };
    }
    case "TextArea": return { ...base, tipo: "texto", exemplo: opcional(a[1]), linhas: num(a[2]) ?? 3, regras: regrasDe(a[3]), padrao: a[4] };
    case "Select":
      return { ...base, tipo: "lista", opcoes: itens(a[1]).map((i) => ({ valor: txt(i.args[0]), titulo: txt(i.args[1]) || txt(i.args[0]) })), exemplo: opcional(a[2]), regras: regrasDe(a[3]), padrao: a[4] };
    case "DatePicker": return { ...base, tipo: a[1] === "range" ? "periodo" : "data", regras: regrasDe(a[2]), padrao: a[3] };
    case "Slider": {
      const min = num(a[2]) ?? 0, max = num(a[3]) ?? 100, passo = num(a[4]) || 1;
      const marcado = lista(a[8] ?? a[5])[0];
      return {
        ...base, rotulo: rotulo ?? opcional(a[6]) ?? nome, tipo: "deslizante", min, max, passo,
        degraus: (max - min) / passo <= (a[1] === "discrete" ? 20 : 10), regras: regrasDe(a[7]), padrao: num(marcado) ?? min,
      };
    }
    case "CheckBoxGroup": case "SwitchGroup": {
      // (label, description, name, defaultChecked)
      const ops = itens(a[1]).map((i) => ({ valor: txt(i.args[2]) || txt(i.args[0]), titulo: txt(i.args[0]) || txt(i.args[2]), descricao: opcional(i.args[1]), marcada: i.args[3] === true }));
      const dado = objeto(a[3]);
      const marcadas = Object.keys(dado).length ? Object.keys(dado).filter((k) => dado[k]) : ops.filter((o) => o.marcada).map((o) => o.valor);
      return { ...base, tipo: x.tipo === "SwitchGroup" ? "chaves" : "varias", opcoes: ops, regras: x.tipo === "SwitchGroup" ? {} : regrasDe(a[2]), padrao: marcadas };
    }
    case "RadioGroup":
      return { ...base, tipo: "uma", opcoes: itens(a[1]).map((i) => ({ valor: txt(i.args[2]) || txt(i.args[0]), titulo: txt(i.args[0]), descricao: opcional(i.args[1]) })), padrao: a[4] ?? a[2], regras: regrasDe(a[3]) };
    case "Chips": case "OptionCards": {
      const cartoes = x.tipo === "OptionCards";
      const ops = itens(a[2]).filter((i) => i.args[cartoes ? 4 : 3] !== true).map((i) => {
        const icone = elementos(i.args[cartoes ? 3 : 2]).find((y) => y.tipo === "Icon");
        return { valor: txt(i.args[0]), titulo: txt(i.args[1]) || txt(i.args[0]), descricao: cartoes ? opcional(i.args[2]) : undefined, icone: icone && <Icone nome={txt(icone.args[0])} tamanho={16} /> };
      });
      return { ...base, tipo: a[1] === "multiple" ? "varias" : "uma", formato: cartoes ? "cartoes" : "pilulas", opcoes: ops, regras: regrasDe(a[3]), padrao: a[4] };
    }
    default: return null;
  }
}

const TIPOS_DE_BOTAO: Record<string, TipoBotao> = { primary: "principal", secondary: "secundario", tertiary: "discreto" };
const botoesDe = (v: Valor | undefined): Elemento[] => elementos(v).flatMap((e) => (e.tipo === "Buttons" ? botoesDe(e.args[0]) : e.tipo === "Button" || e.tipo === "IconButton" ? [e] : []));

function FormDoAgente({ c, nome, titulo, nota, campos, botoes }: { c: Contexto; nome: string; titulo?: string; nota?: string; campos: DadosCampo[]; botoes: Elemento[] }) {
  const dados = botoes.map((b) => {
    const [rotulo, acao, variante, tipo] = b.tipo === "IconButton" ? [b.args[0], b.args[2], b.args[3], null] : b.args;
    return { rotulo: txt(rotulo), acao: acaoDe(acao), variante: opcional(variante) ?? "primary", perigo: tipo === "destructive" };
  });
  if (!dados.length) dados.push({ rotulo: "Enviar", acao: null, variante: "primary", perigo: false });
  const doForm: BotaoDoForm[] = dados.map((d) => ({
    rotulo: d.rotulo, tipo: TIPOS_DE_BOTAO[d.variante] ?? "principal", perigo: d.perigo,
    valida: d.variante === "primary" && !(d.acao?.url && !d.acao.mensagem), comValores: d.variante !== "tertiary",
  }));
  const este = c.gravado.form === nome;
  const principal = dados.find((d) => d.rotulo === c.gravado.escolha)?.variante === "primary";
  const feito = !c.usado ? undefined : !c.gravado.escolha ? "Enviado" : este && principal ? "Enviado" : respondido(c);
  return (
    <Formulario quem={c.quem} titulo={titulo} nota={nota} campos={campos} botoes={doForm} feito={feito} dados={este ? c.gravado.campos : undefined}
      aoAgir={(i, linhas, valores) => {
        const d = dados[i];
        if (d.acao?.url) abrirSite(d.acao.url);
        if (d.acao?.url && !d.acao.mensagem) return;
        const texto = [d.acao?.mensagem || d.rotulo || "Ok", ...linhas];
        if (d.acao?.contexto != null) texto.push(`(${JSON.stringify({ context: d.acao.contexto })})`);
        c.agir(texto, { escolha: d.rotulo, form: nome, campos: valores });
      }} />
  );
}

// ---------- documentos e arquivos ----------

let esquemaGuardado: Promise<Esquema> | null = null;
function useEsquema(): Esquema | null {
  const [e, setE] = useState<Esquema | null>(null);
  if (!e) void (esquemaGuardado ??= api.esquema()).then(setE, () => { esquemaGuardado = null; });
  return e;
}

function Refs({ itens }: { itens: Elemento[] }) {
  const codigoDe = (e: Elemento) => txt(e.args[0]).replace(/^(#|atelier:\/\/doc\/)/, "").toLowerCase();
  const resumos = useResumos(itens.filter((e) => e.tipo === "DocRef").map(codigoDe).filter(Boolean));
  const esquema = useEsquema();
  const dados = itens.flatMap((e): DadosReferencia[] => {
    if (e.tipo === "DocRef") {
      const codigo = codigoDe(e), r = resumos.get(codigo);
      const tipo = esquema?.tipos.find((t) => t.id === r?.tipo_id);
      let estado: DadosEtiqueta | undefined;
      if (esquema && tipo && r?.props) {
        for (const p of propsDoTipo(esquema, tipo)) {
          const v = p.especie === "status" ? r.props[String(p.id)] : null;
          if (typeof v === "string" && v) { estado = { texto: v, cor: opcoesDe(esquema, p, tipo.id).find((o) => o.nome === v)?.cor }; break; }
        }
      }
      return [{
        titulo: r ? `#${codigo} · ${r.titulo || "Sem título"}` : `#${codigo}`, detalhe: r?.na_lixeira ? "Na lixeira" : tipo?.nome ?? "Documento", icone: ListChecks, estado,
        abrir: () => { window.dispatchEvent(new CustomEvent("atelier:link-local", { detail: `atelier://doc/${codigo}` })); },
      }];
    }
    if (e.tipo === "FileRef") {
      const caminho = txt(e.args[0]);
      const partes = caminho.split(/[\\/]/);
      const nome = partes.pop() ?? caminho;
      const ext = nome.split(".").pop()?.toLowerCase() ?? "";
      const icone = /^(xlsx?|csv|tsv|ods)$/.test(ext) ? FileSpreadsheet : /^(png|jpe?g|gif|webp|svg)$/.test(ext) ? IconeDeImagem
        : /^(rs|ts|tsx|js|jsx|py|go|sh|json|toml|ya?ml|html|css|sql)$/.test(ext) ? FileCode : FileText;
      return [{ titulo: nome, detalhe: partes.slice(-2).join("/") || caminho, icone, abrir: () => abrirArquivo(caminho) }];
    }
    return [];
  });
  return <Referencias itens={dados} />;
}

const galeria = (itens: Elemento[]) => (
  <Imagens itens={itens.map((e) => {
    const escrito = txt(e.args[0]);
    const externa = imagemExterna(escrito);
    if (externa) return { src: externa.url, legenda: txt(e.args[1]) || externa.dominio };
    const caminho = /^file:/i.test(escrito) ? caminhoLocal(escrito) ?? escrito : escrito;
    return { src: urlDaImagem(caminho), mini: urlDaImagem(caminho, 360), legenda: txt(e.args[1]) || (caminho.split(/[\\/]/).pop() ?? "") };
  })} />
);

// ---------- desenho, mídia e o que se responde com um texto, uma escolha ou uma ordem ----------

/** `90`, `"1:30"` ou `"1:02:03"`, em segundos. */
function segundos(v: Valor | undefined): number | undefined {
  if (typeof v === "number") return Number.isFinite(v) && v >= 0 ? v : undefined;
  if (typeof v !== "string" || !/^\s*\d+(:\d{1,2}){0,2}(\.\d+)?\s*$/.test(v)) return undefined;
  return v.trim().split(":").reduce((t, p) => t * 60 + Number(p), 0);
}

const marcasDe = (v: Valor | undefined): Marca[] => elementos(v)
  .flatMap((x) => { const inicio = segundos(x.args[0]); return inicio === undefined ? [] : [{ inicio, legenda: txt(x.args[1]), fim: segundos(x.args[2]) }]; })
  .sort((a, b) => a.inicio - b.inicio);

const caminhoDe = (c: string) => (/^file:/i.test(c) ? caminhoLocal(c) ?? c : c);

/** O que o clique num compromisso abre: o código de um documento ou o caminho de um arquivo. */
function abrirAlvo(alvo: string): (() => void) | undefined {
  const codigo = /^(?:#|atelier:\/\/doc\/)?([0-9a-f]{7})$/i.exec(alvo)?.[1];
  if (codigo) return () => { window.dispatchEvent(new CustomEvent("atelier:link-local", { detail: `atelier://doc/${codigo.toLowerCase()}` })); };
  const caminho = caminhoDe(alvo);
  return /^\/|^[a-z]:[\\/]/i.test(caminho) ? () => abrirArquivo(caminho) : undefined;
}

/** Os que já vêm no próprio cartão: dentro de um `Card` sozinhos, não vai outro em volta. */
const PROPRIOS = new Set(["Diagram", "Drawing", "Simulator", "Draft", "BeforeAfter", "Compare", "Priority", "Agenda", "HeatMap", "Audio", "Video"]);

function Novo({ e, c, titulo }: { e: Elemento; c: Contexto; /** o do `CardHeader`, quando o componente não traz o dele */ titulo?: string }) {
  const a = e.args;
  // o que identifica quem foi respondido, quando há mais de um no programa
  const chave = `${e.tipo}:${txt(a[0]).slice(0, 80)}`;
  const meu = c.gravado.form === chave;
  const feito = !c.usado ? undefined : meu ? c.gravado.escolha : respondido(c);
  const guardado = meu ? c.gravado.campos : undefined;
  const responder = (escolha: string, mensagem: string, campos?: Valores) => c.agir([mensagem], { escolha, form: chave, campos });
  const t = (i: number) => opcional(a[i]) ?? titulo;
  switch (e.tipo) {
    case "Diagram": return <Diagrama codigo={txt(a[0])} titulo={t(1)} />;
    case "Drawing": return <DesenhoSvg svg={txt(a[0])} titulo={t(1)} />;
    case "Simulator": {
      const nome = t(1);
      return <Simulador html={txt(a[0])} titulo={nome} altura={num(a[2]) ?? undefined} feito={meu ? c.gravado.escolha : undefined}
        aoMandar={(x) => responder(x, nome ? `${nome}: ${x}` : x)} />;
    }
    case "Draft": return <Rascunho quem={c.quem} texto={txt(a[0])} titulo={t(1)} feito={feito} guardado={opcional(guardado?.texto as Valor)}
      aoResponder={(escolha, mensagem, texto) => responder(escolha, mensagem, { texto })} />;
    case "BeforeAfter": return <AntesDepois quem={c.quem} antes={txt(a[0])} depois={txt(a[1])} titulo={t(2)} codigo={!!opcional(a[3])} perguntar={a[4] !== false} feito={feito} aoResponder={responder} />;
    case "Compare": {
      const caminhos = elementos(a[0]).map((o) => ({
        nome: txt(o.args[0]), resumo: opcional(o.args[1]), pros: lista(o.args[2]).map(txt), contras: lista(o.args[3]).map(txt), indicada: o.args[4] === true,
      }));
      return <Comparacao quem={c.quem} caminhos={caminhos} titulo={t(1)} feito={meu && feito ? `Escolhido: ${feito}` : feito} escolhido={meu ? c.gravado.escolha : undefined}
        aoEscolher={(nome) => responder(nome, `Vamos de ${nome}.`)} />;
    }
    case "Priority": {
      const nome = t(1);
      return <Prioridade quem={c.quem} itens={lista(a[0]).map(txt)} titulo={nome} feito={feito} guardada={Array.isArray(guardado?.ordem) ? (guardado.ordem as string[]) : undefined}
        aoEnviar={(ordem) => responder("Ordem enviada", `${nome ?? "Ordem de prioridade"}:\n${ordem.map((x, i) => `${i + 1}. ${x}`).join("\n")}`, { ordem })} />;
    }
    case "Agenda": return <Agenda titulo={t(1)} itens={elementos(a[0]).map((x): Compromisso => ({
      dia: txt(x.args[0]), titulo: txt(x.args[1]), hora: opcional(x.args[2]),
      cor: CORES.includes(x.args[3] as Cor) ? (x.args[3] as Cor) : "blue", abrir: opcional(x.args[4]) ? abrirAlvo(txt(x.args[4])) : undefined,
    }))} />;
    case "HeatMap": return <Calor datas={lista(a[0]).map(txt)} valores={lista(a[1]).map(num)} titulo={t(2)} unidade={opcional(a[3])} />;
    case "Audio": return <Audio caminho={txt(a[0])} titulo={t(1)} marcas={marcasDe(a[2])} />;
    case "Video": return <Video caminho={txt(a[0])} titulo={t(1)} marcas={marcasDe(a[2])} inicio={segundos(a[3])} fim={segundos(a[4])} capa={opcional(a[5])} />;
    default: return null;
  }
}

// ---------- os componentes ----------

const AVISOS: Record<string, TomAviso> = { neutral: "nota", info: "info", warning: "atencao", success: "sucesso", danger: "erro", error: "erro" };
const CORES_DE_TAG: Record<string, Cor> = { neutral: "gray", info: "blue", success: "green", warning: "yellow", danger: "red" };
const TONS: Record<string, Indicador["tom"]> = { info: "info", success: "sucesso", warning: "atencao", danger: "erro" };
const TAMANHOS: Record<string, string> = { small: "pequeno", large: "grande", "small-heavy": "pequeno forte", "large-heavy": "grande forte" };

function etiquetaDe(v: Valor): DadosEtiqueta {
  if (!eElemento(v)) return { texto: txt(v) };
  const icone = elementos(v.args[1])[0];
  const variante = txt(v.args[3]);
  return { texto: txt(v.args[0]), icone: icone && <Icone nome={txt(icone.args[0])} tamanho={12} />, cor: CORES_DE_TAG[variante] ?? (CORES.includes(variante as Cor) ? (variante as Cor) : "gray") };
}

function iconeETitulo(e: Elemento | undefined): Pick<Indicador, "rotulo" | "icone" | "tom" | "nota"> {
  if (!e) return { rotulo: "" };
  if (e.tipo === "IconText") {
    const icone = elementos(e.args[0])[0];
    return { rotulo: txt(e.args[3]), nota: opcional(e.args[4]), icone: icone && <Icone nome={txt(icone.args[0])} tamanho={15} />, tom: TONS[txt(e.args[1])] ?? "neutro" };
  }
  return { rotulo: txt(e) };
}

/** `MetricIndicatorInline(value, subtext?, trend?)`; `trend.good` diz se a mudança é boa (subir nem sempre é). */
function metrica(e: Elemento): Pick<Indicador, "valor" | "nota" | "variacao"> {
  const t = objeto(e.args[2]);
  const pct = num(t.value);
  const sobe = t.direction !== "down";
  return { valor: txt(e.args[0]), nota: opcional(e.args[1]), variacao: pct == null ? undefined : { pct: sobe ? Math.abs(pct) : -Math.abs(pct), boa: typeof t.good === "boolean" ? t.good : sobe } };
}

function indicadorDe(item: Elemento, curto: boolean): Indicador {
  // (id?, lhs/top, rhs/bottom?): o id é opcional, e às vezes não vem
  const a = eElemento(item.args[0]) ? [null, ...item.args] : item.args;
  const topo = elementos(a[1])[0];
  const baixo = elementos(a[2])[0];
  const base = topo ? iconeETitulo(topo) : { rotulo: txt(a[1]) };
  if (!baixo) return curto || !a[2] ? base : { ...base, valor: txt(a[2]) };
  if (baixo.tipo === "MetricIndicatorInline") return { ...base, ...metrica(baixo) };
  const t = dadosDoTexto(baixo);
  const tom = t.variacao && t.nota ? (t.nota.startsWith("-") ? "ruim" : t.nota.startsWith("+") ? "boa" : undefined) : undefined;
  return { ...base, valor: txt(t.valor), nota: t.nota ?? base.nota, notaTom: tom };
}

/** O que pede resposta solto no programa (botões, listas clicáveis, campos) vai num cartão. */
function pedeResposta(e: Elemento): boolean {
  if (e.tipo === "Buttons" || e.tipo === "Button" || e.tipo === "IconButton" || CAMPOS.has(e.tipo)) return true;
  return e.tipo === "ListBlock" && elementos(e.args[0]).some((i) => !!acaoDe(i.args[4])?.mensagem);
}

function grupoDeEntrada(c: Contexto, grupo: Elemento[], chave: number, titulo?: string, nota?: string): ReactNode {
  const campos = grupo.filter((e) => CAMPOS.has(e.tipo)).map(campoDe).filter((x): x is DadosCampo => !!x);
  if (campos.length) {
    return <FormDoAgente key={chave} c={c} nome="" titulo={titulo} nota={nota} campos={campos} botoes={botoesDe(grupo.filter((e) => !CAMPOS.has(e.tipo)))} />;
  }
  return (
    <Entrada key={chave} quem={c.quem} pede="escolher" titulo={titulo} feito={respondido(c)}>
      {nota && <p className="nc-fraco">{nota}</p>}
      {grupo.map((e, i) => <Peca key={i} e={e} c={c} />)}
    </Entrada>
  );
}

function filhos(c: Contexto, v: Valor | undefined): ReactNode[] {
  const todos = elementos(v);
  const r: ReactNode[] = [];
  for (let i = 0; i < todos.length; i++) {
    if (!pedeResposta(todos[i])) { r.push(<Peca key={i} e={todos[i]} c={c} />); continue; }
    const inicio = i;
    while (i + 1 < todos.length && pedeResposta(todos[i + 1])) i++;
    r.push(grupoDeEntrada(c, todos.slice(inicio, i + 1), inicio));
  }
  return r;
}

const nota = (x: Valor | undefined, y: Valor | undefined) => [opcional(y) && `Vertical: ${opcional(y)}`, opcional(x) && `Horizontal: ${opcional(x)}`].filter(Boolean).join(" · ") || undefined;
const semDados = <p className="nc-fraco">Gráfico sem dados.</p>;

function Peca({ e, c }: { e: Elemento; c: Contexto }): ReactNode {
  const a = e.args;
  switch (e.tipo) {
    case "Card": return <Caixa e={e} c={c} />;
    case "CardHeader": return <header className="nc-cartao-cab">{a[0] != null && <h3>{txt(a[0])}</h3>}{opcional(a[1]) && <p className="nc-fraco">{txt(a[1])}</p>}</header>;
    case "Separator": return <Divisoria />;
    case "TextContent": return <Texto texto={txt(a[0])} className={TAMANHOS[txt(a[1])]} />;
    case "Label": return <Texto texto={txt(a[0])} />;
    case "MarkDownRenderer": return a[1] === "card" || a[1] === "sunk" ? <div className={`nc-caixa ${a[1]}`}><Texto texto={txt(a[0])} /></div> : <Texto texto={txt(a[0])} />;
    case "InlineHeader": return <div className="nc-subtitulo"><b>{txt(a[0])}</b>{opcional(a[1]) && <span className="nc-fraco">{txt(a[1])}</span>}</div>;
    case "CodeBlock": return <Codigo linguagem={opcional(a[0])} codigo={txt(a[1])} />;
    case "TextCallout": case "Callout": {
      if (e.tipo === "Callout" && a[3] === false) return null;
      const titulo = opcional(a[1]), texto = opcional(a[2]);
      return <Aviso tom={AVISOS[txt(a[0])] ?? "nota"} titulo={titulo ?? texto ?? ""} texto={titulo ? texto : undefined} />;
    }

    case "Table": {
      const colunas = elementos(a[0]).map((col): Coluna => {
        const dados = lista(col.args[1]);
        const tipo = txt(col.args[2]);
        const acao = tipo === "action" || (dados.length > 0 && dados.every((v) => eElemento(v) && (v.tipo === "Button" || v.tipo === "Buttons" || v.tipo === "IconButton")));
        return {
          rotulo: txt(col.args[0]), acao, numerica: tipo === "number",
          dados: dados.map((v) => (typeof v === "number" ? v : txt(v))),
          desenhar: dados.some((v) => eElemento(v) || Array.isArray(v))
            ? (v, i) => (eElemento(dados[i]) || Array.isArray(dados[i]) ? <span className="nc-celula">{elementos(dados[i]).map((x, j) => <Peca key={j} e={x} c={c} />)}</span> : typeof v === "number" ? numero(v) : v)
            : undefined,
        };
      });
      return <Tabela colunas={colunas} />;
    }
    case "Col": return null;

    case "OverviewCardBlock": case "SnippetCardBlock": {
      const curto = e.tipo === "SnippetCardBlock";
      // (items, layout?, responsive?, action?, gap?)
      const acao = acaoDe(a[3]);
      return <Indicadores compacto={curto} itens={elementos(a[0]).map((x) => {
        const i = indicadorDe(x, curto);
        return acao && !c.usado ? { ...i, acao: () => clicar(c, i.rotulo, acao) } : i;
      })} />;
    }
    case "OverviewCardItem": case "SnippetCardItem": return <Indicadores compacto={e.tipo === "SnippetCardItem"} itens={[indicadorDe(e, e.tipo === "SnippetCardItem")]} />;
    case "MetricIndicatorInline": return <Indicadores itens={[{ rotulo: "", ...metrica(e) }]} />;
    case "IconText": return <Indicadores compacto itens={[iconeETitulo(e)]} />;
    case "Text": case "BoldText": {
      const t = dadosDoTexto(e);
      return <p className="nc-linha-solta">{e.tipo === "BoldText" ? <b>{txt(t.valor)}</b> : txt(t.valor)}{t.nota && <span className="nc-fraco"> {t.nota}</span>}</p>;
    }
    case "Icon": return <Icone nome={txt(a[0])} />;

    case "EntityList": {
      const par = (v: Valor | undefined): Par | undefined => (v == null ? undefined : { nome: txt(objeto(v).left), valor: txt(objeto(v).right), numero: objeto(v).rightVariant === "number" });
      return <NomeValor linhas={lista(a[0]).map((v) => par(v)!).filter(Boolean)} compacta={a[1] === "small"} cabecalho={par(a[2])} rodape={par(a[3])} />;
    }
    case "TagBlock": return <Etiquetas itens={lista(a[0]).map(etiquetaDe)} />;
    case "Tag": return <span><Etiqueta {...etiquetaDe(e)} /></span>;

    case "BarChart": case "HorizontalBarChart": {
      const categorias = lista(a[0]).map(txt);
      const series = elementos(a[1]).map((s) => ({ nome: txt(s.args[0]), valores: categorias.map((_, i) => num(lista(s.args[1])[i])) }));
      if (!categorias.length || !series.length) return semDados;
      return <Barras categorias={categorias} series={series} deitadas={e.tipo === "HorizontalBarChart"} empilhadas={a[2] === "stacked"} escala={a[2] === "scale"} nota={nota(a[3], a[4])} />;
    }
    case "LineChart": case "AreaChart": {
      const categorias = lista(a[0]).map(txt);
      const series = elementos(a[1]).map((s) => ({ nome: txt(s.args[0]), valores: categorias.map((_, i) => num(lista(s.args[1])[i])) }));
      if (!categorias.length || !series.length) return semDados;
      return <Linhas categorias={categorias} series={series} area={e.tipo === "AreaChart"} forma={a[2] === "linear" ? "reta" : a[2] === "step" ? "degrau" : "curva"} nota={nota(a[3], a[4])} />;
    }
    case "PieChart": case "SingleStackedBarChart": {
      const fatias = elementos(a[0]).filter((x) => x.tipo === "Slice");
      const nomes = fatias.length ? fatias.map((x) => txt(x.args[0])) : lista(a[0]).map(txt);
      const valores = nomes.map((_, i) => Math.max(0, num(fatias.length ? fatias[i].args[1] : lista(a[1])[i]) ?? 0));
      if (!nomes.length) return semDados;
      return <Partes nomes={nomes} valores={valores} formato={e.tipo === "SingleStackedBarChart" ? "barra" : a[2] === "donut" ? "rosca" : "pizza"} />;
    }
    case "ScatterChart": {
      const conjuntos = elementos(a[0]).map((s) => ({
        nome: txt(s.args[0]),
        pontos: elementos(s.args[1]).map((p) => [num(p.args[0]), num(p.args[1])]).filter((p): p is [number, number] => p[0] != null && p[1] != null),
      }));
      if (!conjuntos.some((s) => s.pontos.length)) return semDados;
      return <Dispersao conjuntos={conjuntos} eixoX={opcional(a[1]) ?? "X"} eixoY={opcional(a[2]) ?? "Y"} />;
    }

    case "Steps": return <Guia passos={elementos(a[0]).map((p) => ({ titulo: txt(p.args[0]), texto: txt(p.args[1]), estado: ["feito", "agora", "falta"].includes(txt(p.args[2])) ? (txt(p.args[2]) as "feito" | "agora" | "falta") : undefined }))} />;
    case "ListBlock": {
      const itens = elementos(a[0]).map((i) => {
        const acao = acaoDe(i.args[4]);
        const titulo = txt(i.args[0]);
        return { titulo, subtitulo: opcional(i.args[1]), rotuloAcao: opcional(i.args[3]), clicar: acao ? () => clicar(c, titulo, acao) : undefined };
      });
      return <ListaClicavel itens={itens} numerada={a[1] !== "image"} desligada={c.usado} />;
    }
    case "FollowUpBlock": return <Sugestoes itens={elementos(a[0]).map((i) => txt(i.args[0]))} desligadas={c.usado} aoAgir={(t) => clicar(c, t, null)} />;
    case "FollowUpItem": return <Sugestoes itens={[txt(a[0])]} desligadas={c.usado} aoAgir={(t) => clicar(c, t, null)} />;

    case "Buttons": return <Botoes coluna={a[1] === "column"}>{elementos(a[0]).map((b, i) => <Peca key={i} e={b} c={c} />)}</Botoes>;
    case "Button": {
      const rotulo = txt(a[0]);
      return <Botao tipo={TIPOS_DE_BOTAO[txt(a[2])] ?? "principal"} perigo={a[3] === "destructive"} pequeno={a[4] === "small" || a[4] === "extra-small"} desligado={c.usado} aoClicar={() => clicar(c, rotulo, acaoDe(a[1]))}>{rotulo}</Botao>;
    }
    case "IconButton": {
      const rotulo = txt(a[0]), icone = elementos(a[1])[0];
      return <Botao soIcone tipo={TIPOS_DE_BOTAO[txt(a[3])] ?? "secundario"} icone={<Icone nome={icone ? txt(icone.args[0]) : txt(a[1])} />} desligado={c.usado} aoClicar={() => clicar(c, rotulo, acaoDe(a[2]))}>{rotulo}</Botao>;
    }

    case "Tabs": return <Abas abas={elementos(a[0]).map((t) => ({ nome: txt(t.args[1]) || txt(t.args[0]), conteudo: filhos(c, t.args[2]) }))} />;
    case "Accordion": return <Secoes abertaDeInicio={0} unica={a[1] === true} secoes={elementos(a[0]).map((s) => ({ titulo: txt(s.args[1]) || txt(s.args[0]), conteudo: filhos(c, s.args[2]) }))} />;
    case "SectionBlock": {
      const secoes = elementos(a[0]).map((s) => ({ titulo: txt(s.args[1]) || txt(s.args[0]), conteudo: filhos(c, s.args[2]) }));
      if (a[1] !== false) return <Secoes abertaDeInicio={0} secoes={secoes} />;
      return <div className="nc-pilha">{secoes.map((s, i) => <div key={i} className="nc-pilha"><div className="nc-subtitulo"><b>{s.titulo}</b></div>{s.conteudo}</div>)}</div>;
    }

    case "Form": {
      const campos = elementos(a[2]).map(campoDe).filter((x): x is DadosCampo => !!x);
      return <FormDoAgente c={c} nome={txt(a[0])} campos={campos} botoes={botoesDe(a[1])} />;
    }

    case "Progress": {
      const feito = num(a[1]) ?? 0, total = num(a[2]) || 1;
      const estado = ["andando", "pronto", "falhou"].includes(txt(a[4])) ? (txt(a[4]) as "andando" | "pronto" | "falhou") : feito >= total ? "pronto" : "andando";
      return <Progresso titulo={txt(a[0])} feito={feito} total={total} nota={opcional(a[3])} estado={estado} />;
    }
    case "Refs": return <Refs itens={elementos(a[0])} />;
    case "DocRef": case "FileRef": return <Refs itens={[e]} />;
    case "Timeline":
      return <LinhaDoTempo itens={elementos(a[0]).map((x) => ({ quando: txt(x.args[0]), titulo: txt(x.args[1]), texto: opcional(x.args[2]), cor: CORES.includes(x.args[3] as Cor) ? (x.args[3] as Cor) : undefined }))} />;
    case "ImageGallery": return galeria(elementos(a[0]).filter((x) => x.tipo === "Image"));
    case "Image": return galeria([e]);

    case "Diagram": case "Drawing": case "Simulator": case "Draft": case "BeforeAfter": case "Compare": case "Priority": case "Agenda": case "HeatMap": case "Audio": case "Video":
      return <Novo e={e} c={c} />;

    default: {
      // um campo solto (fora de um formulário e de um grupo): ganha o próprio cartão
      if (CAMPOS.has(e.tipo)) return grupoDeEntrada(c, [e], 0);
      return null;
    }
  }
}

/** `Card(children, sources?)`. Quando ele só tem o que responder, o cartão de entrada basta: não vão dois. */
function Caixa({ e, c }: { e: Elemento; c: Contexto }) {
  const todos = elementos(e.args[0]);
  const fontes: Fonte[] = lista(e.args[1]).map((v) => {
    const f = objeto(v);
    return { titulo: txt(f.title) || txt(f.url), origem: txt(f.sourceName) || txt(f.url), abrir: () => abrirSite(txt(f.url)) };
  });
  const cab = todos.find((x) => x.tipo === "CardHeader");
  const resto = todos.filter((x) => x !== cab);
  const titulo = opcional(cab?.args[0]), sub = opcional(cab?.args[1]);
  if (!fontes.length && resto.length === 1 && PROPRIOS.has(resto[0].tipo)) {
    return <div className="nc-pilha">{sub && <p className="nc-fraco">{sub}</p>}<Novo e={resto[0]} c={c} titulo={titulo} /></div>;
  }
  if (!fontes.length && resto.length) {
    if (resto.length === 1 && resto[0].tipo === "Form") {
      const [nome, botoes, campos] = resto[0].args;
      return <FormDoAgente c={c} nome={txt(nome)} titulo={titulo} nota={sub} campos={elementos(campos).map(campoDe).filter((x): x is DadosCampo => !!x)} botoes={botoesDe(botoes)} />;
    }
    if (resto.every(pedeResposta)) return grupoDeEntrada(c, resto, 0, titulo, sub) as ReactNode;
  }
  return <Cartao fontes={fontes.length ? fontes : undefined}>{filhos(c, todos)}</Cartao>;
}

const CONHECIDOS = /^(Card|CardHeader|Separator|TextContent|Label|MarkDownRenderer|InlineHeader|CodeBlock|TextCallout|Callout|Table|OverviewCardBlock|SnippetCardBlock|OverviewCardItem|SnippetCardItem|MetricIndicatorInline|IconText|Text|BoldText|Icon|EntityList|TagBlock|Tag|BarChart|HorizontalBarChart|LineChart|AreaChart|PieChart|SingleStackedBarChart|ScatterChart|Steps|ListBlock|FollowUpBlock|FollowUpItem|Buttons|Button|IconButton|Tabs|Accordion|SectionBlock|Form|FormControl|Input|TextArea|Select|DatePicker|Slider|CheckBoxGroup|RadioGroup|SwitchGroup|Chips|OptionCards|Progress|Refs|DocRef|FileRef|Timeline|ImageGallery|Image|Diagram|Drawing|Simulator|Draft|BeforeAfter|Compare|Priority|Agenda|HeatMap|Audio|Video)$/;

function Falha({ codigo, erro }: { codigo: string; erro: string }) {
  return <pre className="cv-saida">Não consegui desenhar o componente: {erro}{"\n\n"}{codigo}</pre>;
}

class Guarda extends Component<{ children: ReactNode; codigo: string }, { erro: string | null }> {
  state = { erro: null as string | null };
  static getDerivedStateFromError(e: unknown) { return { erro: e instanceof Error ? e.message : String(e) }; }
  componentDidUpdate(antes: { codigo: string }) { if (antes.codigo !== this.props.codigo && this.state.erro) this.setState({ erro: null }); }
  render() {
    return this.state.erro ? <Falha codigo={this.props.codigo} erro={this.state.erro} /> : this.props.children;
  }
}

function Desenho({ codigo, c }: { codigo: string; c: Contexto }) {
  const raiz = lerPrograma(codigo);
  const algo = raiz && (raiz.tipo === "Card" ? elementos(raiz.args[0]).some((x) => CONHECIDOS.test(x.tipo)) : CONHECIDOS.test(raiz.tipo));
  if (!raiz || !algo) return <Falha codigo={codigo} erro={raiz ? "nenhum componente conhecido" : "falta o `root = Card([...])`"} />;
  return <div className="nc-programa" onClick={(x) => { if ((x.target as HTMLElement).closest("a")) clicarNoMarkdown(x); }}>{filhos(c, [raiz])}</div>;
}

export default function Programa({ codigo, quem, usado, valores, aoAgir }: {
  codigo: string; quem: string; usado?: boolean; valores?: unknown; aoAgir: (texto: string, gravar: Gravado) => void;
}) {
  // o clique trava na hora, sem esperar a conversa devolver
  const [feito, setFeito] = useState<Gravado | null>(null);
  const contexto: Contexto = {
    quem, usado: !!usado || !!feito, gravado: (valores as Gravado | undefined) ?? feito ?? {},
    agir: (linhas, gravar) => {
      if (usado || feito) return;
      setFeito(gravar);
      aoAgir(linhas.join("\n"), gravar);
    },
  };
  return <Guarda codigo={codigo}><Desenho codigo={codigo} c={contexto} /></Guarda>;
}
