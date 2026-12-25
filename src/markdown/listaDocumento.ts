// Widget de bloco `atelier-lista` para CodeMirror 6: tabela ao vivo dos documentos ligados ao documento atual,
// montada com React (`createRoot`) e desmontada de forma limpa em `WidgetType.destroy` para zero vazamento.
import { createElement, useEffect, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { EditorView, WidgetType } from "@codemirror/view";
import { api, type Esquema, type Item, type Propriedade } from "../api";
import { Seletor } from "../components/Seletor";
import { ouvirDados } from "../dados";
import { abrir } from "../ui";
import { contexto } from "./base";
import { lerBlocoLista } from "./links";

let esquemaCache: Promise<Esquema> | null = null;
const raizes = new WeakMap<HTMLElement, Root>();

interface PropsListaDocumento {
  texto: string;
  codigo?: string;
  aoAbrir: (item: Item, aoLado: boolean) => void;
  aoConfigurar: () => void;
  aoMedir: () => void;
}

/** A lista ao vivo dentro do texto: busca de novo quando o bloco muda e quando a janela volta a ter foco. */
function ListaDocumento({ texto, codigo, aoAbrir, aoConfigurar, aoMedir }: PropsListaDocumento) {
  const [itens, setItens] = useState<Item[] | null>(null);
  const [erro, setErro] = useState<string | null>(null);
  const [esquema, setEsquema] = useState<Esquema | null>(null);
  const [recarga, setRecarga] = useState(0);
  const cfg = lerBlocoLista(texto);

  useEffect(() => {
    let vivo = true;
    (esquemaCache ??= api.esquema())
      .then((e) => { if (vivo) setEsquema(e); })
      .catch(() => { esquemaCache = null; });
    const o = ouvirDados(() => setRecarga((n) => n + 1));
    return () => {
      vivo = false;
      o.parar();
    };
  }, []);

  useEffect(() => {
    if (!codigo) return;
    let vivo = true;
    const t = window.setTimeout(() => {
      api.lista(codigo, { tipos: cfg.tipos, relacao: cfg.relacao, ordenar: cfg.ordenar })
        .then((r) => {
          if (vivo) {
            setItens(r);
            setErro(null);
          }
        })
        .catch((e) => {
          if (vivo) setErro(e instanceof Error ? e.message : String(e));
        });
    }, 300);
    return () => {
      vivo = false;
      window.clearTimeout(t);
    };
  }, [texto, codigo, recarga, cfg.tipos, cfg.relacao, cfg.ordenar]);

  useEffect(() => {
    aoMedir();
  }, [itens, erro, esquema, aoMedir]);

  const colunas: Propriedade[] = (cfg.colunas ?? "")
    .split(",")
    .map((n) => n.trim().toLowerCase())
    .filter((n) => n && !["titulo", "título"].includes(n))
    .map((n) => esquema?.propriedades.find((p) => p.nome.toLowerCase() === n))
    .filter((p): p is Propriedade => !!p);

  const mostrar = (it: Item, p: Propriedade) => {
    const v = (it.props as Record<string, unknown>)[String(p.id)];
    if (v == null || v === "") return "";
    return Array.isArray(v) ? v.join(", ") : typeof v === "object" ? JSON.stringify(v) : String(v);
  };

  const mudarStatus = async (it: Item, p: Propriedade, valor: string) => {
    try {
      await api.atualizarItem(it.id, { props: { [p.id]: valor } });
      setRecarga((n) => n + 1);
    } catch (e) {
      setErro(e instanceof Error ? e.message : String(e));
    }
  };

  const opcoesDe = (it: Item, p: Propriedade) => {
    const tp = esquema?.tipos.find((t) => t.id === it.tipo_id)?.propriedades.find((x) => x.propriedade_id === p.id);
    return (tp?.opcoes ?? p.opcoes ?? []).map((o) => o.nome);
  };

  let corpo;
  if (!codigo) {
    corpo = createElement("div", { className: "diagrama-erro" }, 'A lista aparece no documento (aqui não há "este").');
  } else if (erro) {
    corpo = createElement("div", { className: "diagrama-erro" }, `Lista com erro: ${erro}`);
  } else if (!itens) {
    corpo = createElement("div", { className: "diagrama-erro" }, "Buscando…");
  } else {
    const cabecalho = createElement(
      "thead",
      null,
      createElement(
        "tr",
        null,
        createElement("th", null, "Título"),
        ...colunas.map((p) => createElement("th", { key: p.id }, p.nome)),
      ),
    );
    const linhas = itens.length > 0
      ? itens.map((it) => {
        const icone = esquema?.tipos.find((t) => t.id === it.tipo_id)?.icone ?? "·";
        return createElement(
          "tr",
          { key: it.id },
          createElement(
            "td",
            null,
            createElement(
              "button",
              {
                type: "button",
                className: "lista-abrir",
                title: "Abrir (Ctrl+clique: ao lado)",
                onMouseDown: (e: MouseEvent) => e.stopPropagation(),
                onClick: (e: MouseEvent) => aoAbrir(it, e.ctrlKey || e.metaKey),
              },
              createElement("span", { className: "doc-icone" }, icone),
              " ",
              createElement("span", { className: "id-item" }, `#${it.codigo}`),
              " ",
              it.titulo || "Sem título",
            ),
          ),
          ...colunas.map((p) => {
            const val = mostrar(it, p);
            return createElement(
              "td",
              { key: p.id },
              p.especie === "status" || p.especie === "selecao"
                ? createElement(
                  Seletor,
                  { value: val, aoMudar: (v: string) => mudarStatus(it, p, v) },
                  !val && createElement("option", { value: "" }, "—"),
                  ...opcoesDe(it, p).map((o) => createElement("option", { key: o, value: o }, o)),
                )
                : val,
            );
          }),
        );
      })
      : [
        createElement(
          "tr",
          { key: "vazio" },
          createElement("td", { colSpan: colunas.length + 1, className: "vazio" }, "Nenhum documento ligado ainda."),
        ),
      ];
    corpo = createElement("table", null, cabecalho, createElement("tbody", null, ...linhas));
  }

  return createElement(
    "div",
    { className: "lista-no-texto-conteudo" },
    corpo,
    createElement(
      "button",
      {
        type: "button",
        className: "btn diagrama-botao",
        onMouseDown: (e: MouseEvent) => {
          e.preventDefault();
          e.stopPropagation();
        },
        onClick: (e: MouseEvent) => {
          e.preventDefault();
          e.stopPropagation();
          aoConfigurar();
        },
      },
      "Configurar a lista",
    ),
  );
}

/** Widget de bloco para ```atelier-lista: tabela interativa com botão "Configurar a lista" que revela o código. */
export class ListaDocumentoWidget extends WidgetType {
  constructor(readonly fonte: string, readonly codigo?: string) {
    super();
  }

  eq(o: ListaDocumentoWidget): boolean {
    return o.fonte === this.fonte && o.codigo === this.codigo;
  }

  toDOM(view: EditorView): HTMLElement {
    const caixa = document.createElement("div");
    caixa.className = "lista-no-texto md-lista-documento";
    caixa.contentEditable = "false";

    const aoAbrir = (item: Item, aoLado: boolean) => {
      if (aoLado) {
        abrir({ v: "item", id: item.id }, true);
        return;
      }
      const c = view.state.facet(contexto);
      if (c.aoMencao) c.aoMencao(item.codigo);
      else c.abrirDocumento(item.codigo);
    };

    const aoConfigurar = () => {
      const pos = view.posAtDOM(caixa);
      const primeira = view.state.doc.lineAt(pos).number;
      const alvo = view.state.doc.line(Math.min(primeira + 1, view.state.doc.lines));
      view.focus();
      view.dispatch({ selection: { anchor: alvo.from }, scrollIntoView: true });
    };

    const aoMedir = () => {
      if (caixa.isConnected) view.requestMeasure();
    };

    const root = createRoot(caixa);
    raizes.set(caixa, root);
    root.render(createElement(ListaDocumento, {
      texto: this.fonte,
      codigo: this.codigo,
      aoAbrir,
      aoConfigurar,
      aoMedir,
    }));
    return caixa;
  }

  destroy(dom: HTMLElement): void {
    const root = raizes.get(dom);
    if (!root) return;
    raizes.delete(dom);
    // unmount assíncrono evita aviso do React 19 quando o EditorView desmonta durante o commit do componente pai
    queueMicrotask(() => root.unmount());
  }

  ignoreEvent(): boolean {
    return true;
  }
}
