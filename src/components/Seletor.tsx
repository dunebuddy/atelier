import { Children, CSSProperties, Fragment, isValidElement, ReactElement, ReactNode, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ChevronDown, Search } from "lucide-react";
import { calcularPosicaoMenu, zoomDoBody } from "../menuFlutuante";

/**
 * Lista de escolha própria, no tema do atelier, no lugar do select nativo (que muda de cara entre o WebKitGTK do Linux
 * e o WebView2 do Windows). Aceita os mesmos filhos do select — `<option value disabled>` e `<optgroup label>` —, então a
 * troca é só o nome da tag e o `onChange` (`aoMudar` recebe o valor, não o evento).
 *
 * Teclado: Enter, Espaço, ↑ e ↓ abrem; com a lista aberta, ↑ ↓ Home End andam, Enter escolhe, Esc fecha (sem fechar a janela
 * em que o seletor está) e letras pulam para a opção que começa com elas. A lista sai do pai (portal no `body`), então não é
 * cortada por painel nem modal, e vira para cima quando falta lugar embaixo.
 */

/** A lista rola a partir daqui (px locais, como o `max-height` dela). */
const ALTURA_MAXIMA = 420;

export type OpcaoSeletor = {
  valor: string | number;
  rotulo: string;
  desligada?: boolean;
  esquerda?: ReactNode;
  direita?: ReactNode;
};

export type GrupoSeletor = {
  grupo: string;
  opcoes: OpcaoSeletor[];
};

export type ItemSeletor = OpcaoSeletor | GrupoSeletor;

export interface Opcao {
  tipo: "opcao";
  valor: string;
  rotulo: string;
  desligada: boolean;
  chave: string;
  esquerda?: ReactNode;
  direita?: ReactNode;
}
type Grupo = { tipo: "grupo"; rotulo: string; chave: string };
type Linha = Opcao | Grupo;

function linhasDeOpcoes(itens: ItemSeletor[]): Linha[] {
  const saida: Linha[] = [];
  itens.forEach((item, i) => {
    if ("grupo" in item) {
      saida.push({ tipo: "grupo", rotulo: item.grupo, chave: `g.${i}` });
      item.opcoes.forEach((o, j) => {
        saida.push({
          tipo: "opcao",
          valor: String(o.valor),
          rotulo: o.rotulo,
          desligada: !!o.desligada,
          chave: `g.${i}.${j}`,
          esquerda: o.esquerda,
          direita: o.direita,
        });
      });
    } else {
      saida.push({
        tipo: "opcao",
        valor: String(item.valor),
        rotulo: item.rotulo,
        desligada: !!item.desligada,
        chave: `o.${i}`,
        esquerda: item.esquerda,
        direita: item.direita,
      });
    }
  });
  return saida;
}

function textoDe(no: ReactNode): string {
  if (no == null || typeof no === "boolean") return "";
  if (typeof no === "string" || typeof no === "number") return String(no);
  if (Array.isArray(no)) return no.map(textoDe).join("");
  if (isValidElement(no)) return textoDe((no.props as { children?: ReactNode }).children);
  return "";
}

/** Achata os `<option>`/`<optgroup>` (com fragmentos, listas e `cond && <option/>`) numa lista de linhas. */
function linhasDe(filhos: ReactNode, saida: Linha[] = [], prefixo = ""): Linha[] {
  Children.forEach(filhos, (f, i) => {
    if (!isValidElement(f)) return;
    const el = f as ReactElement<{ children?: ReactNode; value?: string | number; disabled?: boolean; label?: string }>;
    const chave = `${prefixo}${i}`;
    if (el.type === Fragment) linhasDe(el.props.children, saida, `${chave}.`);
    else if (el.type === "optgroup") {
      saida.push({ tipo: "grupo", rotulo: el.props.label ?? "", chave });
      linhasDe(el.props.children, saida, `${chave}.`);
    } else if (el.type === "option") {
      const rotulo = textoDe(el.props.children);
      saida.push({ tipo: "opcao", valor: el.props.value == null ? rotulo : String(el.props.value), rotulo, desligada: !!el.props.disabled, chave });
    }
  });
  return saida;
}

function normalizarBusca(s: string): string {
  return s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase().trim();
}

export function Seletor({
  value,
  aoMudar,
  children,
  opcoes: opcoesProp,
  className,
  style,
  title,
  disabled,
  id,
  comBusca = false,
  placeholderBusca = "Filtrar…",
  trocarComSetas = false,
  "aria-label": rotuloAria,
}: {
  value: string | number;
  aoMudar: (valor: string) => void;
  children?: ReactNode;
  opcoes?: ItemSeletor[];
  className?: string;
  style?: CSSProperties;
  title?: string;
  disabled?: boolean;
  id?: string;
  comBusca?: boolean;
  placeholderBusca?: string;
  /** Quando verdadeiro, ↑/↓/Home/End com o seletor fechado trocam de opção na hora sem abrir a lista. */
  trocarComSetas?: boolean;
  "aria-label"?: string;
}) {
  const linhas = useMemo(() => (opcoesProp ? linhasDeOpcoes(opcoesProp) : linhasDe(children)), [opcoesProp, children]);
  const opcoes = useMemo(() => linhas.filter((l): l is Opcao => l.tipo === "opcao"), [linhas]);
  const atual = opcoes.find((o) => o.valor === String(value)) ?? opcoes[0];

  const [aberto, setAberto] = useState(false);
  const [filtro, setFiltro] = useState("");
  const [ativa, setAtiva] = useState(-1); // índice em `opcoesVisiveis`
  const [pos, setPos] = useState<{ top: number; left: number; minWidth: number; maxHeight: number; maxWidth?: number } | null>(null);
  const botao = useRef<HTMLButtonElement>(null);
  const lista = useRef<HTMLDivElement>(null);
  const inputBusca = useRef<HTMLInputElement>(null);
  const busca = useRef({ texto: "", em: 0 });
  const idLista = useId();

  const linhasVisiveis = useMemo(() => {
    if (!comBusca || !filtro.trim()) return linhas;
    const q = normalizarBusca(filtro);
    const out: Linha[] = [];
    let grupoPendente: Grupo | null = null;
    for (const l of linhas) {
      if (l.tipo === "grupo") {
        grupoPendente = l;
      } else if (normalizarBusca(l.rotulo).includes(q)) {
        if (grupoPendente) {
          out.push(grupoPendente);
          grupoPendente = null;
        }
        out.push(l);
      }
    }
    return out;
  }, [linhas, comBusca, filtro]);

  const opcoesVisiveis = useMemo(
    () => linhasVisiveis.filter((l): l is Opcao => l.tipo === "opcao"),
    [linhasVisiveis],
  );

  // refs para o ouvinte de teclado (que vive fora do ciclo do React) enxergar sempre o estado de agora
  const estado = useRef({ opcoes: opcoesVisiveis, ativa, atual, comBusca });
  estado.current = { opcoes: opcoesVisiveis, ativa, atual, comBusca };
  const aoMudarRef = useRef(aoMudar);
  aoMudarRef.current = aoMudar;
  const valorRef = useRef(String(value));
  valorRef.current = String(value);

  const abrir = useCallback(() => {
    setFiltro("");
    const i = opcoes.findIndex((o) => o === atual && !o.desligada);
    setAtiva(i >= 0 ? i : opcoes.findIndex((o) => !o.desligada));
    setAberto(true);
  }, [opcoes, atual]);

  const fechar = useCallback((devolverFoco = true) => {
    setAberto(false);
    setPos(null);
    setFiltro("");
    if (devolverFoco) botao.current?.focus({ preventScroll: true });
  }, []);

  const escolher = useCallback((o: Opcao) => {
    if (o.desligada) return;
    fechar();
    if (o.valor !== valorRef.current) aoMudarRef.current(o.valor);
  }, [fechar]);

  // quando filtra, aponta para a primeira opção válida
  useEffect(() => {
    if (!aberto || !comBusca) return;
    const idx = opcoesVisiveis.findIndex((o) => o === atual && !o.desligada);
    setAtiva(idx >= 0 ? idx : opcoesVisiveis.findIndex((o) => !o.desligada));
  }, [aberto, comBusca, filtro, opcoesVisiveis, atual]);

  // foca a busca ao abrir
  useEffect(() => {
    if (aberto && comBusca) {
      requestAnimationFrame(() => inputBusca.current?.focus({ preventScroll: true }));
    }
  }, [aberto, comBusca]);

  // posição: embaixo do botão; sem lugar, em cima; nunca passa da borda da janela. O body pode ter zoom CSS: o rect do botão e a
  // janela vêm em px reais, e a lista (fixed dentro do body) é posicionada em px locais, então a conta é a de menuFlutuante.ts
  useLayoutEffect(() => {
    if (!aberto || !botao.current) return;
    const a = botao.current.getBoundingClientRect();
    const z = zoomDoBody();
    const p = calcularPosicaoMenu(
      { top: a.top, bottom: a.bottom, left: a.left },
      {
        largura: lista.current?.offsetWidth ?? a.width / z,
        altura: Math.min(lista.current?.scrollHeight ?? 0, ALTURA_MAXIMA),
        janelaLargura: window.innerWidth,
        janelaAltura: window.innerHeight,
        zoom: z,
      },
    );
    setPos({ top: p.top, left: p.left, minWidth: a.width / z, maxHeight: Math.min(p.maxHeight ?? ALTURA_MAXIMA, ALTURA_MAXIMA), maxWidth: p.maxWidth });
  }, [aberto, opcoesVisiveis]);

  // enquanto aberta, a lista é dona do teclado e do mouse
  useEffect(() => {
    if (!aberto) return;
    const andar = (de: number, passo: 1 | -1) => {
      const { opcoes: os } = estado.current;
      for (let i = de + passo; i >= 0 && i < os.length; i += passo) if (!os[i].desligada) return i;
      return de;
    };
    const tecla = (e: KeyboardEvent) => {
      const { opcoes: os, ativa: a, comBusca: buscando } = estado.current;
      const noCampo = buscando && document.activeElement === inputBusca.current;
      const toma = () => { e.preventDefault(); e.stopImmediatePropagation(); };
      if (e.key === "Escape") { toma(); fechar(); return; }
      if (e.key === "Tab") { fechar(false); return; }
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === "ArrowDown") { toma(); setAtiva(a < 0 ? os.findIndex((o) => !o.desligada) : andar(a, 1)); }
      else if (e.key === "ArrowUp") { toma(); setAtiva(a < 0 ? os.findIndex((o) => !o.desligada) : andar(a, -1)); }
      else if (!noCampo && e.key === "Home") { toma(); setAtiva(os.findIndex((o) => !o.desligada)); }
      else if (!noCampo && e.key === "End") { toma(); setAtiva(os.length - 1 - [...os].reverse().findIndex((o) => !o.desligada)); }
      else if (e.key === "Enter" || (!noCampo && e.key === " ")) {
        toma();
        if (a >= 0 && os[a]) escolher(os[a]);
      } else if (!noCampo && e.key.length === 1) {
        // digitou letras: pula para a primeira opção que começa com o que foi digitado
        toma();
        const b = busca.current;
        const agora = Date.now();
        b.texto = agora - b.em > 700 ? e.key.toLowerCase() : b.texto + e.key.toLowerCase();
        b.em = agora;
        const i = os.findIndex((o) => !o.desligada && o.rotulo.toLowerCase().startsWith(b.texto));
        if (i >= 0) setAtiva(i);
      }
    };
    const fora = (e: Event) => {
      const alvo = e.target as Node;
      if (lista.current?.contains(alvo) || botao.current?.contains(alvo)) return;
      fechar(false);
    };
    const rolou = (e: Event) => { if (!lista.current?.contains(e.target as Node)) fechar(false); };
    window.addEventListener("keydown", tecla, true);
    window.addEventListener("mousedown", fora, true);
    window.addEventListener("scroll", rolou, true);
    const soltar = () => fechar(false);
    window.addEventListener("resize", soltar);
    window.addEventListener("blur", soltar);
    return () => {
      window.removeEventListener("keydown", tecla, true);
      window.removeEventListener("mousedown", fora, true);
      window.removeEventListener("scroll", rolou, true);
      window.removeEventListener("resize", soltar);
      window.removeEventListener("blur", soltar);
    };
  }, [aberto, fechar, escolher]);

  // a opção ativa fica sempre à vista
  useEffect(() => {
    if (!aberto || ativa < 0) return;
    lista.current?.querySelector<HTMLElement>(`[data-i="${ativa}"]`)?.scrollIntoView({ block: "nearest" });
  }, [aberto, ativa, pos]);

  // se o seletor some ou é desligado com a lista aberta, ela fecha
  useEffect(() => { if (disabled) setAberto(false); }, [disabled]);

  const semEscolha = !atual || atual.desligada;
  let indice = -1;

  return (
    <>
      <button
        ref={botao}
        type="button"
        id={id}
        className={`seletor${className ? ` ${className}` : ""}${aberto ? " aberto" : ""}`}
        style={style}
        title={title}
        disabled={disabled}
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={aberto}
        aria-controls={aberto ? idLista : undefined}
        aria-label={rotuloAria}
        onClick={() => (aberto ? fechar() : abrir())}
        onKeyDown={(e) => {
          if (aberto) return; // a lista aberta cuida das teclas (ouvinte da janela)
          if (trocarComSetas && (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Home" || e.key === "End")) {
            e.preventDefault();
            const habilitadas = opcoes.filter((o) => !o.desligada);
            if (!habilitadas.length) return;
            const i = habilitadas.findIndex((o) => o === atual);
            let alvo: Opcao | undefined;
            if (e.key === "ArrowDown") alvo = habilitadas[Math.min(i < 0 ? 0 : i + 1, habilitadas.length - 1)];
            else if (e.key === "ArrowUp") alvo = habilitadas[Math.max(i < 0 ? 0 : i - 1, 0)];
            else if (e.key === "Home") alvo = habilitadas[0];
            else if (e.key === "End") alvo = habilitadas[habilitadas.length - 1];
            if (alvo && alvo.valor !== valorRef.current) aoMudarRef.current(alvo.valor);
            return;
          }
          if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter" || e.key === " ") { e.preventDefault(); abrir(); }
        }}
      >
        {atual?.esquerda && <span className="seletor-esq">{atual.esquerda}</span>}
        <span className={`seletor-valor${semEscolha ? " vazio" : ""}`}>{atual?.rotulo ?? ""}</span>
        {atual?.direita && <span className="seletor-dir">{atual.direita}</span>}
        <ChevronDown size={13} className="seletor-seta" aria-hidden />
      </button>
      {aberto && createPortal(
        <div
          ref={lista}
          id={idLista}
          role="listbox"
          className="seletor-lista"
          style={{ top: pos?.top, left: pos?.left ?? -9999, minWidth: pos?.minWidth, maxHeight: pos?.maxHeight, maxWidth: pos?.maxWidth, visibility: pos ? "visible" : "hidden" }}
          // a lista é do body: sem isto, "clique fora" de um popover ou modal ao redor leria a escolha como clique fora
          onMouseDown={(e) => {
            e.stopPropagation();
            if (!(e.target instanceof HTMLInputElement)) e.preventDefault();
          }}
        >
          {comBusca && (
            <div className="seletor-busca">
              <Search size={13} aria-hidden />
              <input
                ref={inputBusca}
                type="text"
                value={filtro}
                placeholder={placeholderBusca}
                aria-label={placeholderBusca}
                onChange={(e) => setFiltro(e.target.value)}
              />
            </div>
          )}
          {linhasVisiveis.length === 0 ? (
            <div className="seletor-vazio">Nenhuma opção encontrada</div>
          ) : (
            linhasVisiveis.map((l) => {
              if (l.tipo === "grupo") return <div key={l.chave} className="seletor-grupo" role="presentation">{l.rotulo}</div>;
              indice += 1;
              const i = indice;
              const marcada = l === atual;
              return (
                <div
                  key={l.chave}
                  data-i={i}
                  role="option"
                  aria-selected={marcada}
                  aria-disabled={l.desligada || undefined}
                  className={`seletor-opcao${i === ativa ? " ativa" : ""}${marcada ? " marcada" : ""}${l.desligada ? " desligada" : ""}`}
                  onMouseMove={() => { if (!l.desligada && i !== ativa) setAtiva(i); }}
                  onClick={() => escolher(l)}
                >
                  {l.esquerda && <span className="seletor-esq">{l.esquerda}</span>}
                  <span className="seletor-texto">{l.rotulo}</span>
                  {l.direita && <span className="seletor-dir">{l.direita}</span>}
                </div>
              );
            })
          )}
        </div>,
        document.body,
      )}
    </>
  );
}
