// O editor dos arquivos .md e dos documentos: CodeMirror 6 sobre o próprio texto (abrir e salvar sem mexer não muda um
// byte), com a marcação à mostra só na linha do cursor. Os pedaços estão em src/markdown/.
import { MutableRefObject, ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Compartment, EditorState } from "@codemirror/state";
import { drawSelection, EditorView, keymap, placeholder as cmPlaceholder, tooltips } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import {
  Bold, Code, Heading1, Heading2, Heading3, Italic, Link2, List, ListChecks, ListOrdered, Lock, Paperclip, Quote,
  SquareCode, Strikethrough, Table as IconeTabela, Unlink,
} from "lucide-react";
import { bate, ATALHOS } from "../atalhos";
import { colarEspecial } from "../colar";
import { calcularInsercao, descreverDestino, elementoAVista, registrarEditorDitado } from "../ditadoAlvo";
import { itensDoLink, menuDe } from "../menuContexto";
import { itensDoCodigo } from "../menus";
import { abrir, falhou } from "../ui";
import { abrirCodigo } from "./Mencoes";
import { aoVivo } from "../markdown/aoVivo";
import { contexto, fimDoCabecalho, texto } from "../markdown/base";
import { busca } from "../markdown/busca";
import { comandos, formatarMarkdownArquivo } from "../markdown/comandos";
import { conflitos, manterMeu, pegarDoAgente, quebra, receber, veioDeFora } from "../markdown/deFora";
import { abrirLink, barra as normalizarBarra, type DocComPasta, EH_IMAGEM, guardarNoCofre } from "../markdown/links";
import { alternar, alternarBloco, Bloco, formatavel, linkNaSelecao, Marca, porLink, temBloco, temMarca, tirarLink } from "../markdown/marcas";
import { separador } from "../markdown/texto";
import "../editorMarkdown.css";

export interface EditorMd {
  /** o texto como vai para o disco (sem o BOM) */
  texto(): string;
  /** o disco mudou: `base` é o que o editor conhecia e `novo` o de agora. Devolve os conflitos em aberto. */
  receber(base: string, novo: string): number;
  manterMeu(): void;
  pegarDoAgente(): void;
  focar(): void;
  /** insere arquivos/imagens (caminhos relativos ou absolutos) na posição solta ou no cursor */
  inserirArquivos(caminhos: string[], ponto?: { x: number; y: number }): void;
}

/** Depois de quanto tempo parado a linha do cursor deixa de ser "a que estou escrevendo". */
const ESCREVENDO_MS = 30_000;

/** Atalho do app que o CodeMirror usaria para outra coisa (Ctrl+Alt+↑, Ctrl+/...): é do app. */
const doApp = (e: KeyboardEvent) =>
  !(e.ctrlKey && e.altKey && !e.shiftKey && /^(Key|Digit)/.test(e.code)) // AltGr
  && ATALHOS.some((a) => a.id !== "menu" && bate(a.id, e));

/** Onde a seleção está, nas medidas da caixa do editor (sem o zoom do app). */
interface Ancora { x: number; topo: number; base: number; altura: number; largura: number }

const codificarSrc = (s: string) => encodeURI(s).replace(/\(/g, "%28").replace(/\)/g, "%29").replace(/#/g, "%23");

function inserirCaminhosNoView(v: EditorView, caminhos: string[], pasta?: string, ponto?: { x: number; y: number }) {
  if (!caminhos.length || !v.dom.isConnected) return;
  const pos = ponto ? v.posAtCoords({ x: ponto.x, y: ponto.y }) : null;
  const de = pos ?? v.state.selection.main.from;
  const ate = pos ?? v.state.selection.main.to;
  const partes = caminhos.map((c) => {
    const tipo = EH_IMAGEM.test(c) ? "image" : "file";
    return formatarMarkdownArquivo(tipo, c, pasta) + (tipo === "image" ? "" : " ");
  });
  const textoFinal = partes.join("\n");
  const insercao = texto(textoFinal);
  v.focus();
  v.dispatch({
    changes: { from: de, to: ate, insert: insercao },
    selection: { anchor: de + insercao.length },
    userEvent: "input.drop",
  });
}

export function EditorMarkdown({
  inicial,
  pasta = "",
  oculto = false,
  api,
  aoMudar,
  aoConflito,
  aoSair,
  modo = "arquivo",
  placeholder,
  autoFoco,
  barra: comBarra,
  codigo,
  aoMencao,
  aoColarArquivo,
  aoColarCaminhos,
  aoEscolherArquivo,
  relacionados,
  habilitarCofre,
}: {
  inicial: string;
  pasta?: string;
  oculto?: boolean;
  api?: MutableRefObject<EditorMd | null>;
  aoMudar: (texto: string) => void;
  aoConflito?: (quantos: number) => void;
  /** o foco saiu do editor (e do menu dele) */
  aoSair?: () => void;
  modo?: "arquivo" | "documento";
  placeholder?: string;
  autoFoco?: boolean;
  /** mostra a barra fixa de formatação acima do texto (ex.: checklist) */
  barra?: boolean;
  /** código do documento atual (para `atelier-lista` e `guardarNoCofre`) */
  codigo?: string;
  aoMencao?: (codigo: string) => void;
  aoColarArquivo?: (f: File) => Promise<string | null>;
  aoColarCaminhos?: (caminhos: string[]) => Promise<string[]>;
  aoEscolherArquivo?: () => Promise<string[]>;
  relacionados?: () => Promise<DocComPasta[]>;
  habilitarCofre?: boolean;
}) {
  const caixa = useRef<HTMLDivElement>(null);
  const onde = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<EditorView | null>(null);
  const [ancora, setAncora] = useState<Ancora | null>(null);
  const [, setTickBarra] = useState(0);
  const contextoComp = useRef(new Compartment());
  const pastaAtualRef = useRef(pasta);
  if (pasta) pastaAtualRef.current = pasta;

  const retorno = useRef({
    aoMudar, aoConflito, aoSair, aoMencao, aoColarArquivo, aoColarCaminhos, aoEscolherArquivo, relacionados,
    codigo, comBarra: !!comBarra,
  });
  retorno.current = {
    aoMudar, aoConflito, aoSair, aoMencao, aoColarArquivo, aoColarCaminhos, aoEscolherArquivo, relacionados,
    codigo, comBarra: !!comBarra,
  };
  const escondido = useRef(false); // Esc esconde o menu até a seleção mudar

  const montarContexto = (p: string, cod?: string) => contexto.of({
    pasta: p,
    codigo: cod,
    abrirLink: (url) => { if (!url.startsWith("#")) abrirLink(url, pastaAtualRef.current || undefined); },
    abrirDocumento: (c) => { abrirCodigo(c, (r) => abrir(r, true)); },
    aoMencao: retorno.current.aoMencao ? (c) => retorno.current.aoMencao?.(c) : undefined,
    aoEscolherArquivo: retorno.current.aoEscolherArquivo ? () => retorno.current.aoEscolherArquivo!() : undefined,
    relacionados: retorno.current.relacionados ? () => retorno.current.relacionados!() : undefined,
  });

  useLayoutEffect(() => {
    let digitou = { quando: 0, linha: -1 };
    let soltando = 0;
    const medir = (v: EditorView) => {
      v.requestMeasure({
        key: "menu-selecao",
        read(): Ancora | null {
          const { from, to, empty } = v.state.selection.main;
          const fora = caixa.current;
          if (!fora) return null;
          const temFoco = v.hasFocus || fora.querySelector(".md-menu")?.contains(document.activeElement);
          if (empty || escondido.current || !temFoco || !formatavel(v.state)) return null;
          const a = v.coordsAtPos(from, 1), b = v.coordsAtPos(to, -1);
          const r = fora.getBoundingClientRect(), s = v.scrollDOM.getBoundingClientRect();
          const ini = a ?? b, fim = b ?? a;
          if (!ini || !fim || fim.bottom < s.top || ini.top > s.bottom) return null; // rolou para longe
          const z = r.width / fora.offsetWidth || 1;
          const mesmaLinha = Math.abs(ini.top - fim.top) < 4;
          return {
            x: ((mesmaLinha ? (ini.left + fim.right) / 2 : ini.left) - r.left) / z,
            topo: (ini.top - r.top) / z,
            base: (fim.bottom - r.top) / z,
            altura: fora.offsetHeight,
            largura: fora.offsetWidth,
          };
        },
        write(a) { setAncora(a); },
      });
    };
    const v = new EditorView({
      parent: onde.current!,
      state: EditorState.create({
        doc: inicial,
        extensions: [
          quebra.of(EditorState.lineSeparator.of(separador(inicial))),
          history(),
          drawSelection(),
          EditorView.lineWrapping,
          markdown({ base: markdownLanguage }),
          contextoComp.current.of(montarContexto(pastaAtualRef.current, codigo)),
          conflitos,
          placeholder ? cmPlaceholder(placeholder) : [],
          EditorView.domEventHandlers({
            // antes das teclas do CodeMirror: o que é atalho do app segue para a janela
            keydown: (e) => {
              if (e.key === "Escape" && !e.ctrlKey && v.state.selection.main.empty === false && caixa.current?.querySelector(".md-menu")) {
                escondido.current = true;
                setAncora(null);
                return true;
              }
              return doApp(e);
            },
            paste: (e, viewAtual) => {
              if (!retorno.current.aoColarArquivo && !retorno.current.aoColarCaminhos) return false;
              const especial = colarEspecial(e.clipboardData);
              if (!especial) return false;
              e.preventDefault();
              (async () => {
                const { arquivos, caminhos } = await especial;
                const guardados: { caminho: string | null; imagem: boolean }[] = [];
                if (retorno.current.aoColarArquivo) {
                  for (const f of arquivos) {
                    guardados.push({ caminho: await retorno.current.aoColarArquivo(f), imagem: f.type.startsWith("image/") });
                  }
                }
                if (caminhos.length && retorno.current.aoColarCaminhos) {
                  for (const c of (await retorno.current.aoColarCaminhos(caminhos)) ?? []) {
                    guardados.push({ caminho: c, imagem: EH_IMAGEM.test(c) });
                  }
                }
                const trechos: string[] = [];
                for (const { caminho, imagem } of guardados) {
                  if (!caminho) continue;
                  // o primeiro colado pode criar a pasta do documento antes de a página recarregar: infere pelo caminho
                  if (!pastaAtualRef.current) {
                    const inferida = normalizarBarra(caminho).match(/^(.*)\/insumos\/[^/]+$/)?.[1];
                    if (inferida) {
                      pastaAtualRef.current = inferida;
                      if (viewAtual.dom.isConnected) {
                        viewAtual.dispatch({ effects: contextoComp.current.reconfigure(montarContexto(inferida, retorno.current.codigo)) });
                      }
                    }
                  }
                  const p = pastaAtualRef.current || undefined;
                  if (imagem) {
                    const nome = caminho.split(/[\\/]/).pop() ?? caminho;
                    trechos.push(
                      p
                        ? formatarMarkdownArquivo("image", caminho, p)
                        : `![${nome}](${codificarSrc(`insumos/${nome}`)})`,
                    );
                  } else {
                    trechos.push(formatarMarkdownArquivo("file", caminho, p) + " ");
                  }
                }
                if (!trechos.length || !viewAtual.dom.isConnected) return;
                const textoFinal = trechos.join("\n");
                const insercao = texto(textoFinal);
                const { from, to } = viewAtual.state.selection.main;
                viewAtual.focus();
                viewAtual.dispatch({
                  changes: { from, to, insert: insercao },
                  selection: { anchor: from + insercao.length },
                  userEvent: "input.paste",
                });
              })().catch(falhou);
              return true;
            },
          }),
          aoVivo,
          comandos,
          // no modo arquivo o menu "/" se ajeita dentro do editor; no modo documento usa a janela inteira
          modo === "arquivo"
            ? tooltips({ tooltipSpace: (x) => x.scrollDOM.getBoundingClientRect() })
            : tooltips({ position: "fixed" }),
          busca,
          keymap.of([
            { key: "Mod-b", run: (x) => alternar(x, "negrito") },
            { key: "Mod-i", run: (x) => alternar(x, "italico") },
            indentWithTab,
            ...defaultKeymap,
            ...historyKeymap,
          ]),
          // o que se cola vem com a quebra de qualquer lugar: entra com a do arquivo
          EditorView.clipboardInputFilter.of((t, s) => t.replace(/\r\n?/g, "\n").replace(/\n/g, s.lineBreak)),
          EditorView.contentAttributes.of({
            spellcheck: "false",
            "aria-label": modo === "documento" ? "Texto do documento" : "Texto do arquivo",
          }),
          EditorView.updateListener.of((u) => {
            const deFora = u.transactions.some((t) => t.annotation(veioDeFora));
            // critério de ouro (0 bytes alterados): só notifica edição quando o texto mudou por ação local
            if (u.docChanged && !deFora) {
              digitou = { quando: Date.now(), linha: u.state.doc.lineAt(u.state.selection.main.head).number };
              retorno.current.aoMudar(u.state.sliceDoc());
            }
            const antes = u.startState.field(conflitos).lista.length, agora = u.state.field(conflitos).lista.length;
            if (antes !== agora || deFora) retorno.current.aoConflito?.(agora);
            if (u.selectionSet) escondido.current = false;
            if (u.selectionSet || u.docChanged || u.focusChanged || u.geometryChanged) {
              medir(u.view);
              if (retorno.current.comBarra) setTickBarra((n) => n + 1);
            }
          }),
        ],
      }),
    });
    const rolar = () => medir(v);
    // o menu só aparece com o botão solto: durante o arrasto ficaria debaixo do ponteiro
    const apertar = (e: MouseEvent) => { if (e.button === 0) { escondido.current = true; setAncora(null); } };
    const soltarBotao = () => { window.clearTimeout(soltando); soltando = window.setTimeout(() => { escondido.current = false; medir(v); }, 0); };
    v.scrollDOM.addEventListener("scroll", rolar);
    v.contentDOM.addEventListener("mousedown", apertar);
    window.addEventListener("mouseup", soltarBotao);
    const fachada: EditorMd = {
      texto: () => v.state.sliceDoc(),
      receber: (base, novo) => {
        // a linha em que se está escrevendo não muda sozinha, mesmo que já tenha sido salva
        const linha = v.state.doc.lineAt(v.state.selection.main.head).number;
        const escrevendo = v.hasFocus && digitou.linha === linha && Date.now() - digitou.quando < ESCREVENDO_MS;
        return receber(v, base, novo, escrevendo ? linha - 1 : undefined);
      },
      manterMeu: () => manterMeu(v),
      pegarDoAgente: () => pegarDoAgente(v),
      focar: () => v.focus(),
      inserirArquivos: (caminhos, ponto) => inserirCaminhosNoView(v, caminhos, pastaAtualRef.current || undefined, ponto),
    };
    if (api) api.current = fachada;
    const soltarDitado = registrarEditorDitado(v.dom, {
      capturar: () => {
        const { from: fromIni, to: toIni } = v.state.selection.main;
        const docInicial = v.state.doc;
        return {
          elemento: v.contentDOM,
          destino: descreverDestino(v.dom),
          envia: false,
          vivo: () => v.dom.isConnected,
          aVista: () => elementoAVista(v.contentDOM),
          inserir: (t) => {
            if (!v.dom.isConnected) return false;
            const sel = v.state.doc === docInicial ? { from: fromIni, to: toIni } : v.state.selection.main;
            const from = Math.max(0, Math.min(sel.from, v.state.doc.length));
            const to = Math.max(from, Math.min(sel.to, v.state.doc.length));
            const antes = from > 0 ? v.state.sliceDoc(from - 1, from) : "";
            const depois = to < v.state.doc.length ? v.state.sliceDoc(to, to + 1) : "";
            const { inserir, cursorOffset } = calcularInsercao(antes, depois, t);
            if (!inserir) return true;
            v.focus();
            v.dispatch({
              changes: { from, to, insert: inserir },
              selection: { anchor: from + cursorOffset },
              scrollIntoView: true,
              userEvent: "input.dictate",
            });
            return true;
          },
        };
      },
    });
    if (autoFoco && modo === "documento") {
      v.dispatch({ selection: { anchor: v.state.doc.length } });
      v.focus();
    } else {
      // o cursor começa depois do cabeçalho YAML, para ele aparecer desenhado
      const fm = fimDoCabecalho(v.state);
      if (fm) v.dispatch({ selection: { anchor: Math.min(fm + 1, v.state.doc.length) } });
    }
    setView(v);
    return () => {
      soltarDitado();
      window.removeEventListener("mouseup", soltarBotao);
      window.clearTimeout(soltando);
      if (api) api.current = null;
      v.destroy();
    };
    // o texto de fora entra por receber(); o editor nasce uma vez por arquivo/documento
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // mantém o facet `contexto` sincronizado quando pasta, código ou callbacks mudam (ex.: pasta criada após abrir)
  const temMencao = !!aoMencao;
  const temEscolher = !!aoEscolherArquivo;
  const temRelacionados = !!relacionados;
  useEffect(() => {
    pastaAtualRef.current = pasta;
    if (!view || !view.dom.isConnected) return;
    view.dispatch({ effects: contextoComp.current.reconfigure(montarContexto(pasta, codigo)) });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, pasta, codigo, temMencao, temEscolher, temRelacionados]);

  useEffect(() => {
    if (oculto) { setAncora(null); return; }
    if (!view) return;
    if (modo === "arquivo" ? autoFoco !== false : !!autoFoco) view.focus();
  }, [oculto, view, modo, autoFoco]);

  return (
    <div
      ref={caixa}
      className={`md-editor${modo === "documento" ? " md-documento" : ""}`}
      hidden={oculto}
      onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) { setAncora(null); retorno.current.aoSair?.(); } }}
      onContextMenu={(e) => {
        const alvo = e.target as Element;
        const citado = alvo.closest?.(".mencao[data-codigo], [data-codigo]")?.getAttribute("data-codigo");
        const url = alvo.closest?.("[data-url]")?.getAttribute("data-url");
        const temSel = !!view && !view.state.selection.main.empty;
        const p = pastaAtualRef.current || undefined;
        menuDe(() => [
          ...(url && !url.startsWith("#") ? itensDoLink(url, () => abrirLink(url, p)) : []),
          ...(temSel && habilitarCofre ? [{ rotulo: "Guardar no cofre", icone: <Lock size={14} />, ao: () => guardarNoCofre(view!, codigo) }] : []),
          ...(citado ? ["sep" as const, ...itensDoCodigo(citado)] : []),
        ], { noCampo: true, abrirLink: (href) => abrirLink(href, p) })(e);
      }}
    >
      {comBarra && view && (
        <BarraEditor
          view={view}
          codigo={codigo}
          habilitarCofre={habilitarCofre}
          aoArquivo={aoEscolherArquivo ? () => {
            retorno.current.aoEscolherArquivo?.()
              .then((cs) => inserirCaminhosNoView(view, cs, pastaAtualRef.current || undefined))
              .catch(() => {});
          } : undefined}
        />
      )}
      <div ref={onde} className="md-onde" />
      {view && ancora && !oculto && (
        <MenuSelecao view={view} ancora={ancora} modo={modo} habilitarCofre={habilitarCofre} codigo={codigo} />
      )}
    </div>
  );
}

/** Barra fixa de formatação (opcional, ex.: checklist). */
function BarraEditor({ view, codigo, habilitarCofre, aoArquivo }: { view: EditorView; codigo?: string; habilitarCofre?: boolean; aoArquivo?: () => void }) {
  const [link, setLink] = useState<string | null>(null);
  const s = view.state;
  const P = { size: 15 };
  const botao = (titulo: string, ativo: boolean, faz: () => void, icone: ReactNode) => (
    <button
      type="button"
      className={`barra-ed-btn${ativo ? " ativo" : ""}`}
      title={titulo}
      aria-label={titulo}
      aria-pressed={ativo}
      onMouseDown={(e) => e.preventDefault()}
      onClick={faz}
    >
      {icone}
    </button>
  );
  const marca = (m: Marca, titulo: string, icone: ReactNode) =>
    botao(titulo, temMarca(s, m), () => { alternar(view, m); view.focus(); }, icone);
  const bloco = (b: Bloco, titulo: string, icone: ReactNode) =>
    botao(titulo, temBloco(s, b), () => { alternarBloco(view, b); view.focus(); }, icone);

  const linkAtual = linkNaSelecao(s);
  const abrirLinkInput = () => {
    if (link != null) { setLink(null); return; }
    const noUrl = linkAtual?.getChild("URL");
    setLink(noUrl ? s.doc.sliceString(noUrl.from, noUrl.to).replace(/^<|>$/g, "") : "");
  };
  const aplicarLink = () => {
    const u = (link ?? "").trim();
    if (u) porLink(view, u);
    else if (linkAtual) tirarLink(view);
    setLink(null);
    view.focus();
  };

  return (
    <div className="barra-ed" role="toolbar" aria-label="Formatação do texto">
      {marca("negrito", "Negrito (Ctrl+B)", <Bold {...P} />)}
      {marca("italico", "Itálico (Ctrl+I)", <Italic {...P} />)}
      {marca("riscado", "Riscado", <Strikethrough {...P} />)}
      {marca("codigo", "Código no texto", <Code {...P} />)}
      <span className="barra-ed-sep" />
      {bloco("h2", "Título médio", <Heading2 {...P} />)}
      {bloco("h3", "Título pequeno", <Heading3 {...P} />)}
      <span className="barra-ed-sep" />
      {bloco("lista", "Lista", <List {...P} />)}
      {bloco("numerada", "Lista numerada", <ListOrdered {...P} />)}
      {bloco("tarefa", "Tarefas", <ListChecks {...P} />)}
      {bloco("citacao", "Citação", <Quote {...P} />)}
      {bloco("codigoBloco", "Bloco de código", <SquareCode {...P} />)}
      {bloco("tabela", "Tabela", <IconeTabela {...P} />)}
      <span className="barra-ed-sep" />
      {botao("Link (selecione o texto antes)", !!linkAtual, abrirLinkInput, <Link2 {...P} />)}
      {aoArquivo && botao("Arquivo do computador (vai para insumos/)", false, aoArquivo, <Paperclip {...P} />)}
      {habilitarCofre && botao(
        "Guardar no cofre (selecione a senha ou o token antes): o trecho sai do texto e fica um link 🔒",
        false,
        () => guardarNoCofre(view, codigo),
        <Lock {...P} />,
      )}
      {link != null && (
        <input
          className="campo barra-ed-link"
          autoFocus
          placeholder="https://… (Enter aplica, vazio tira o link)"
          value={link}
          onChange={(e) => setLink(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") { e.preventDefault(); aplicarLink(); }
            if (e.key === "Escape") { e.preventDefault(); setLink(null); view.focus(); }
          }}
        />
      )}
    </div>
  );
}

/** O menuzinho que aparece sobre o trecho escolhido. */
function MenuSelecao({
  view, ancora, modo, habilitarCofre, codigo,
}: {
  view: EditorView;
  ancora: Ancora;
  modo: "arquivo" | "documento";
  habilitarCofre?: boolean;
  codigo?: string;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [lugar, setLugar] = useState<{ left: number; top: number } | null>(null);
  const [url, setUrl] = useState<string | null>(null);
  const { from, to } = view.state.selection.main;
  useEffect(() => setUrl(null), [from, to]);

  // embaixo da seleção; quando não cabe, em cima
  useLayoutEffect(() => {
    const m = menu.current!;
    const w = m.offsetWidth, h = m.offsetHeight;
    const cabeEmbaixo = ancora.base + h + 8 <= ancora.altura;
    const topBruto = cabeEmbaixo ? ancora.base + 6 : ancora.topo - h - 6;
    const top = modo === "documento"
      ? (cabeEmbaixo ? ancora.base + 6 : ancora.topo - h - 6)
      : Math.max(4, Math.min(topBruto, ancora.altura - h - 4));
    setLugar({ left: Math.max(4, Math.min(ancora.x - w / 2, ancora.largura - w - 4)), top });
  }, [ancora, modo, url === null]);

  const s = view.state;
  const botao = (titulo: string, ativo: boolean, icone: ReactNode, faz: () => void) => (
    <button type="button" className={`barra-ed-btn${ativo ? " ativo" : ""}`} title={titulo} aria-label={titulo} aria-pressed={ativo} onClick={faz}>{icone}</button>
  );
  const marca = (m: Marca, titulo: string, icone: ReactNode) => botao(titulo, temMarca(s, m), icone, () => { alternar(view, m); view.focus(); });
  const bloco = (b: Bloco, titulo: string, icone: ReactNode) => botao(titulo, temBloco(s, b), icone, () => { alternarBloco(view, b); view.focus(); });
  const link = linkNaSelecao(s);

  return (
    <div
      ref={menu}
      className="md-menu"
      role="toolbar"
      aria-label="Formatar o trecho"
      style={lugar ?? { left: 0, top: 0, visibility: "hidden" }}
      // o foco (e a seleção) ficam no texto
      onMouseDown={(e) => { if (!(e.target instanceof HTMLInputElement)) e.preventDefault(); }}
    >
      {url === null ? (
        <>
          {marca("negrito", "Negrito (Ctrl+B)", <Bold size={15} />)}
          {marca("italico", "Itálico (Ctrl+I)", <Italic size={15} />)}
          {marca("riscado", "Riscado", <Strikethrough size={15} />)}
          {marca("codigo", "Código", <Code size={15} />)}
          {botao(link ? "Tirar o link" : "Link", !!link, link ? <Unlink size={15} /> : <Link2 size={15} />, () => {
            if (link) { tirarLink(view); view.focus(); } else setUrl("");
          })}
          <span className="md-menu-sep" />
          {bloco("h1", "Título grande", <Heading1 size={15} />)}
          {bloco("h2", "Título médio", <Heading2 size={15} />)}
          {bloco("h3", "Título pequeno", <Heading3 size={15} />)}
          <span className="md-menu-sep" />
          {bloco("lista", "Lista", <List size={15} />)}
          {bloco("tarefa", "Lista de tarefas", <ListChecks size={15} />)}
          {habilitarCofre && (
            <>
              <span className="md-menu-sep" />
              {botao("Guardar no cofre", false, <Lock size={15} />, () => guardarNoCofre(view, codigo))}
            </>
          )}
        </>
      ) : (
        <form
          onSubmit={(e) => { e.preventDefault(); if (url.trim()) porLink(view, url.trim()); setUrl(null); view.focus(); }}
          onKeyDown={(e) => { if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); setUrl(null); view.focus(); } }}
        >
          <input autoFocus className="campo mono" placeholder="endereço ou arquivo" value={url} onChange={(e) => setUrl(e.target.value)} />
          <button type="submit" className="btn primario">Pôr o link</button>
        </form>
      )}
    </div>
  );
}
