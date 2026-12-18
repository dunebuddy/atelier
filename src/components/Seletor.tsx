import { Children, CSSProperties, Fragment, isValidElement, ReactElement, ReactNode, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown } from "lucide-react";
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

type Opcao = { tipo: "opcao"; valor: string; rotulo: string; desligada: boolean; chave: string };
type Grupo = { tipo: "grupo"; rotulo: string; chave: string };
type Linha = Opcao | Grupo;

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

export function Seletor({
  value,
  aoMudar,
  children,
  className,
  style,
  title,
  disabled,
  id,
  "aria-label": rotuloAria,
}: {
  value: string | number;
  aoMudar: (valor: string) => void;
  children: ReactNode;
  className?: string;
  style?: CSSProperties;
  title?: string;
  disabled?: boolean;
  id?: string;
  "aria-label"?: string;
}) {
  const linhas = useMemo(() => linhasDe(children), [children]);
  const opcoes = useMemo(() => linhas.filter((l): l is Opcao => l.tipo === "opcao"), [linhas]);
  const atual = opcoes.find((o) => o.valor === String(value)) ?? opcoes[0];

  const [aberto, setAberto] = useState(false);
  const [ativa, setAtiva] = useState(-1); // índice em `opcoes`
  const [pos, setPos] = useState<{ top: number; left: number; minWidth: number; maxHeight: number; maxWidth?: number } | null>(null);
  const botao = useRef<HTMLButtonElement>(null);
  const lista = useRef<HTMLDivElement>(null);
  const busca = useRef({ texto: "", em: 0 });
  const idLista = useId();

  // refs para o ouvinte de teclado (que vive fora do ciclo do React) enxergar sempre o estado de agora
  const estado = useRef({ opcoes, ativa, atual });
  estado.current = { opcoes, ativa, atual };
  const aoMudarRef = useRef(aoMudar);
  aoMudarRef.current = aoMudar;
  const valorRef = useRef(String(value));
  valorRef.current = String(value);

  const abrir = useCallback(() => {
    const i = estado.current.opcoes.findIndex((o) => o === estado.current.atual && !o.desligada);
    setAtiva(i >= 0 ? i : estado.current.opcoes.findIndex((o) => !o.desligada));
    setAberto(true);
  }, []);

  const fechar = useCallback((devolverFoco = true) => {
    setAberto(false);
    setPos(null);
    if (devolverFoco) botao.current?.focus({ preventScroll: true });
  }, []);

  const escolher = useCallback((o: Opcao) => {
    if (o.desligada) return;
    fechar();
    if (o.valor !== valorRef.current) aoMudarRef.current(o.valor);
  }, [fechar]);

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
  }, [aberto, opcoes]);

  // enquanto aberta, a lista é dona do teclado e do mouse
  useEffect(() => {
    if (!aberto) return;
    const andar = (de: number, passo: 1 | -1) => {
      const { opcoes: os } = estado.current;
      for (let i = de + passo; i >= 0 && i < os.length; i += passo) if (!os[i].desligada) return i;
      return de;
    };
    const tecla = (e: KeyboardEvent) => {
      const { opcoes: os, ativa: a } = estado.current;
      const toma = () => { e.preventDefault(); e.stopImmediatePropagation(); };
      if (e.key === "Escape") { toma(); fechar(); return; }
      if (e.key === "Tab") { fechar(false); return; }
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === "ArrowDown") { toma(); setAtiva(a < 0 ? os.findIndex((o) => !o.desligada) : andar(a, 1)); }
      else if (e.key === "ArrowUp") { toma(); setAtiva(a < 0 ? os.findIndex((o) => !o.desligada) : andar(a, -1)); }
      else if (e.key === "Home") { toma(); setAtiva(os.findIndex((o) => !o.desligada)); }
      else if (e.key === "End") { toma(); setAtiva(os.length - 1 - [...os].reverse().findIndex((o) => !o.desligada)); }
      else if (e.key === "Enter" || e.key === " ") {
        toma();
        if (a >= 0 && os[a]) escolher(os[a]);
      } else if (e.key.length === 1) {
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
          if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Enter" || e.key === " ") { e.preventDefault(); abrir(); }
        }}
      >
        <span className={`seletor-valor${semEscolha ? " vazio" : ""}`}>{atual?.rotulo ?? ""}</span>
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
          onMouseDown={(e) => { e.stopPropagation(); e.preventDefault(); }}
        >
          {linhas.map((l) => {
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
                <span className="seletor-texto">{l.rotulo}</span>
                {marcada && !l.desligada && <Check size={13} className="seletor-marca" aria-hidden />}
              </div>
            );
          })}
        </div>,
        document.body,
      )}
    </>
  );
}
