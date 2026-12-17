// O editor dos arquivos .md: CodeMirror 6 sobre o próprio texto do arquivo (abrir e salvar sem mexer não muda um
// byte), com a marcação à mostra só na linha do cursor. Os pedaços estão em src/markdown/.
import { MutableRefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { EditorState } from "@codemirror/state";
import { drawSelection, EditorView, keymap, tooltips } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { Bold, Code, Heading1, Heading2, Heading3, Italic, Link2, List, ListChecks, Strikethrough, Unlink } from "lucide-react";
import { bate, ATALHOS } from "../atalhos";
import { abrir } from "../ui";
import { calcularInsercao, descreverDestino, elementoAVista, registrarEditorDitado } from "../ditadoAlvo";
import { abrirLink } from "./Editor";
import { abrirCodigo } from "./Mencoes";
import { contexto, fimDoCabecalho } from "../markdown/base";
import { aoVivo } from "../markdown/aoVivo";
import { busca } from "../markdown/busca";
import { comandos } from "../markdown/comandos";
import { conflitos, manterMeu, pegarDoAgente, quebra, receber, veioDeFora } from "../markdown/deFora";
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
}

/** Depois de quanto tempo parado a linha do cursor deixa de ser "a que estou escrevendo". */
const ESCREVENDO_MS = 30_000;

/** Atalho do app que o CodeMirror usaria para outra coisa (Ctrl+Alt+↑, Ctrl+/...): é do app. */
const doApp = (e: KeyboardEvent) =>
  !(e.ctrlKey && e.altKey && !e.shiftKey && /^(Key|Digit)/.test(e.code)) // AltGr
  && ATALHOS.some((a) => a.id !== "menu" && bate(a.id, e));

/** Onde a seleção está, nas medidas da caixa do editor (sem o zoom do app). */
interface Ancora { x: number; topo: number; base: number; altura: number; largura: number }

export function EditorMarkdown({ inicial, pasta, oculto, api, aoMudar, aoConflito, aoSair }: {
  inicial: string;
  pasta: string;
  oculto: boolean;
  api: MutableRefObject<EditorMd | null>;
  aoMudar: (texto: string) => void;
  aoConflito: (quantos: number) => void;
  /** o foco saiu do editor (e do menu dele) */
  aoSair: () => void;
}) {
  const caixa = useRef<HTMLDivElement>(null);
  const onde = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<EditorView | null>(null);
  const [ancora, setAncora] = useState<Ancora | null>(null);
  const retorno = useRef({ aoMudar, aoConflito, aoSair });
  retorno.current = { aoMudar, aoConflito, aoSair };
  const escondido = useRef(false); // Esc esconde o menu até a seleção mudar

  useLayoutEffect(() => {
    let digitou = { quando: 0, linha: -1 };
    let soltando = 0;
    const medir = (v: EditorView) => {
      v.requestMeasure({
        key: "menu-selecao",
        read(): Ancora | null {
          const { from, to, empty } = v.state.selection.main;
          const fora = caixa.current!;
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
          contexto.of({ pasta, abrirLink: (url) => { if (!url.startsWith("#")) abrirLink(url, pasta); }, abrirDocumento: (c) => { abrirCodigo(c, (r) => abrir(r, true)); } }),
          conflitos,
          EditorView.domEventHandlers({
            // antes das teclas do CodeMirror: o que é atalho do app segue para a janela
            keydown: (e) => {
              if (e.key === "Escape" && !e.ctrlKey && v.state.selection.main.empty === false && caixa.current!.querySelector(".md-menu")) {
                escondido.current = true;
                setAncora(null);
                return true;
              }
              return doApp(e);
            },
          }),
          aoVivo,
          comandos,
          // o menu "/" se ajeita dentro do editor (senão a barra de cima o corta)
          tooltips({ tooltipSpace: (x) => x.scrollDOM.getBoundingClientRect() }),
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
          EditorView.contentAttributes.of({ spellcheck: "false", "aria-label": "Texto do arquivo" }),
          EditorView.updateListener.of((u) => {
            const deFora = u.transactions.some((t) => t.annotation(veioDeFora));
            if (u.docChanged) {
              if (!deFora) digitou = { quando: Date.now(), linha: u.state.doc.lineAt(u.state.selection.main.head).number };
              retorno.current.aoMudar(u.state.sliceDoc());
            }
            const antes = u.startState.field(conflitos).lista.length, agora = u.state.field(conflitos).lista.length;
            if (antes !== agora || deFora) retorno.current.aoConflito(agora);
            if (u.selectionSet) escondido.current = false;
            if (u.selectionSet || u.docChanged || u.focusChanged || u.geometryChanged) medir(u.view);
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
    api.current = {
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
    };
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
    // o cursor começa depois do cabeçalho YAML, para ele aparecer desenhado
    const fm = fimDoCabecalho(v.state);
    if (fm) v.dispatch({ selection: { anchor: Math.min(fm + 1, v.state.doc.length) } });
    setView(v);
    return () => {
      soltarDitado();
      window.removeEventListener("mouseup", soltarBotao);
      window.clearTimeout(soltando);
      api.current = null;
      v.destroy();
    };
    // o texto de fora entra por receber(); o editor nasce uma vez por arquivo
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => { if (!oculto && view) view.focus(); else setAncora(null); }, [oculto, view]);

  return (
    <div
      ref={caixa}
      className="md-editor"
      hidden={oculto}
      onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) { setAncora(null); retorno.current.aoSair(); } }}
    >
      <div ref={onde} className="md-onde" />
      {view && ancora && !oculto && <MenuSelecao view={view} ancora={ancora} />}
    </div>
  );
}

/** O menuzinho que aparece sobre o trecho escolhido. */
function MenuSelecao({ view, ancora }: { view: EditorView; ancora: Ancora }) {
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
    const top = cabeEmbaixo ? ancora.base + 6 : ancora.topo - h - 6;
    setLugar({ left: Math.max(4, Math.min(ancora.x - w / 2, ancora.largura - w - 4)), top: Math.max(4, Math.min(top, ancora.altura - h - 4)) });
  }, [ancora, url === null]);

  const s = view.state;
  const botao = (titulo: string, ativo: boolean, icone: React.ReactNode, faz: () => void) => (
    <button type="button" className={`barra-ed-btn${ativo ? " ativo" : ""}`} title={titulo} aria-label={titulo} aria-pressed={ativo} onClick={faz}>{icone}</button>
  );
  const marca = (m: Marca, titulo: string, icone: React.ReactNode) => botao(titulo, temMarca(s, m), icone, () => { alternar(view, m); view.focus(); });
  const bloco = (b: Bloco, titulo: string, icone: React.ReactNode) => botao(titulo, temBloco(s, b), icone, () => { alternarBloco(view, b); view.focus(); });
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
