// O calendário que flutua sobre a conversa: dias, meses e anos, atalhos, teclado e período.
// Vai direto no <body> para nada o cortar nem ele empurrar o que está embaixo.
import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import { createPortal } from "react-dom";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { data } from "../formato";

export type Periodo = [Date | null, Date | null];

const nomeDoMes = (m: number, curto?: boolean) => new Date(2026, m, 1).toLocaleDateString("pt-BR", { month: curto ? "short" : "long" }).replace(".", "");
const dia = (d: Date, mais = 0) => new Date(d.getFullYear(), d.getMonth(), d.getDate() + mais);
/** Anda em meses sem pular: 31/01 + 1 mês é o fim de fevereiro. */
const emMeses = (d: Date, n: number) => {
  const fim = new Date(d.getFullYear(), d.getMonth() + n + 1, 0).getDate();
  return new Date(d.getFullYear(), d.getMonth() + n, Math.min(d.getDate(), fim));
};
const mesmo = (a: Date | null, b: Date) => !!a && a.toDateString() === b.toDateString();
const SEMANA = ["domingo", "segunda", "terça", "quarta", "quinta", "sexta", "sábado"];

export function Calendario({ ancora, valor, mudar, periodo, rotulo, fechar }: {
  ancora: RefObject<HTMLElement | null>; valor: Periodo; mudar: (v: Periodo) => void; periodo?: boolean; rotulo: string;
  /** `voltar`: devolve o foco ao campo (Esc ou escolha feita) */
  fechar: (voltar: boolean) => void;
}) {
  const hoje = dia(new Date());
  const [foco, setFoco] = useState(() => dia(valor[0] ?? hoje));
  const [vista, setVista] = useState<"dias" | "meses" | "anos">("dias");
  const [sobre, setSobre] = useState<Date | null>(null);
  const [lugar, setLugar] = useState<{ left: number; top: number; acima: boolean } | null>(null);
  const caixa = useRef<HTMLDivElement>(null);
  const focar = useRef(true);

  // abre para baixo; se não couber, para cima
  useLayoutEffect(() => {
    const por = () => {
      const a = ancora.current, c = caixa.current;
      if (!a || !c) return;
      const r = a.getBoundingClientRect(), h = c.offsetHeight, w = c.offsetWidth;
      const embaixo = window.innerHeight - r.bottom - 14, emcima = r.top - 14;
      const acima = h > embaixo && emcima > embaixo;
      const top = acima ? r.top - h - 6 : r.bottom + 6;
      setLugar({ left: Math.max(8, Math.min(r.left, window.innerWidth - w - 8)), top: Math.max(8, Math.min(top, window.innerHeight - h - 8)), acima });
    };
    por();
    window.addEventListener("resize", por);
    window.addEventListener("scroll", por, true);
    return () => { window.removeEventListener("resize", por); window.removeEventListener("scroll", por, true); };
  }, [ancora, vista, foco.getMonth(), foco.getFullYear()]);

  useEffect(() => {
    const fora = (e: MouseEvent) => { if (!caixa.current?.contains(e.target as Node) && !ancora.current?.contains(e.target as Node)) fechar(false); };
    document.addEventListener("mousedown", fora);
    return () => document.removeEventListener("mousedown", fora);
  });
  // o foco acompanha o dia, o mês ou o ano marcado, mas só depois de o teclado (ou a abertura) pedir
  useEffect(() => {
    if (!lugar || !focar.current) return;
    focar.current = false;
    caixa.current?.querySelector<HTMLElement>("[data-foco]")?.focus({ preventScroll: true });
  });

  const irPara = (d: Date, comFoco = false) => { focar.current = comFoco; setFoco(d); };
  const vistaNova = (v: typeof vista) => { focar.current = true; setVista(v); };
  const escolher = (d: Date) => {
    const [a, b] = valor;
    irPara(d, true);
    if (!periodo) { mudar([d, null]); fechar(true); }
    else if (!a || b || d < a) mudar([d, null]);
    else { mudar([a, d]); fechar(true); }
  };

  const passoDaSeta = vista === "dias" ? 1 : vista === "meses" ? 12 : 144;
  const teclas = (e: KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); if (vista === "dias") fechar(true); else vistaNova("dias"); return; }
    if (e.key === "Tab") {
      // enquanto está aberto, o Tab roda dentro do calendário
      const todos = [...caixa.current!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")].filter((b) => b.tabIndex >= 0);
      const i = todos.indexOf(document.activeElement as HTMLButtonElement);
      e.preventDefault();
      todos[(i + (e.shiftKey ? -1 : 1) + todos.length) % todos.length]?.focus();
      return;
    }
    if (!(e.target as HTMLElement).closest(".nc-cal-grade")) return;
    const lado = { ArrowLeft: -1, ArrowRight: 1 }[e.key], altura = { ArrowUp: -1, ArrowDown: 1 }[e.key];
    let novo: Date | null = null;
    if (vista === "dias") {
      if (lado) novo = dia(foco, lado);
      else if (altura) novo = dia(foco, 7 * altura);
      else if (e.key === "Home") novo = dia(foco, -foco.getDay());
      else if (e.key === "End") novo = dia(foco, 6 - foco.getDay());
      else if (e.key === "PageUp" || e.key === "PageDown") novo = emMeses(foco, (e.key === "PageUp" ? -1 : 1) * (e.shiftKey ? 12 : 1));
    } else if (lado || altura) novo = emMeses(foco, (lado ?? altura! * 3) * (vista === "meses" ? 1 : 12));
    if (!novo) return;
    e.preventDefault();
    irPara(novo, true);
  };

  const ano = foco.getFullYear(), mes = foco.getMonth();
  const [a, b] = valor;
  // no período, antes do segundo clique, mostra até onde iria
  const fim = b ?? (periodo && a && sobre && sobre > a ? sobre : null);
  // seis semanas sempre: a altura não muda de um mês para o outro
  const primeiro = new Date(ano, mes, 1);
  const dias = Array.from({ length: 42 }, (_, i) => dia(primeiro, i - primeiro.getDay()));
  const primeiroAno = ano - (ano % 12);

  return createPortal(
    <div ref={caixa} className={`nc-calendario${lugar?.acima ? " acima" : ""}`} role="dialog" aria-label={rotulo} onKeyDown={teclas}
      style={lugar ? { left: lugar.left, top: lugar.top } : { left: 0, top: 0, visibility: "hidden" }}>
      <div className="nc-cal-cab">
        <button type="button" className="btn-icone mini" onClick={() => irPara(emMeses(foco, -passoDaSeta))} aria-label={vista === "dias" ? "Mês anterior" : "Anterior"}><ChevronLeft size={14} /></button>
        <span aria-live="polite">
          {vista === "dias" && <button type="button" onClick={() => vistaNova("meses")} title="Escolher o mês">{nomeDoMes(mes)}</button>}
          {vista !== "anos" ? <button type="button" onClick={() => vistaNova("anos")} title="Escolher o ano">{ano}</button> : <b>{primeiroAno} a {primeiroAno + 11}</b>}
        </span>
        <button type="button" className="btn-icone mini" onClick={() => irPara(emMeses(foco, passoDaSeta))} aria-label={vista === "dias" ? "Próximo mês" : "Próximo"}><ChevronRight size={14} /></button>
      </div>

      {vista === "dias" && (
        <div className="nc-cal-grade dias" role="grid" onMouseLeave={() => setSobre(null)}>
          {SEMANA.map((s) => <span key={s} className="nc-cal-semana" title={s}>{s[0].toUpperCase()}</span>)}
          {dias.map((d) => {
            const inicio = mesmo(a, d), final = mesmo(fim, d);
            const meio = !!a && !!fim && d > a && d < fim;
            const marcado = mesmo(foco, d);
            const classes = [
              d.getMonth() !== mes && "fora", mesmo(hoje, d) && "hoje", (inicio || (b && final)) && "escolhido",
              periodo && fim && inicio && !mesmo(fim, d) && "inicio", periodo && final && !mesmo(a, d) && "final", meio && "meio", !b && final && "previa",
            ].filter(Boolean).join(" ");
            return (
              <button type="button" key={d.toDateString()} className={classes} tabIndex={marcado ? 0 : -1} data-foco={marcado || undefined}
                aria-label={d.toLocaleDateString("pt-BR", { weekday: "long", day: "numeric", month: "long", year: "numeric" })}
                aria-pressed={inicio || mesmo(b, d)} aria-current={mesmo(hoje, d) ? "date" : undefined}
                onClick={() => escolher(d)} onMouseEnter={() => setSobre(d)} onFocus={() => setSobre(d)}>
                {d.getDate()}
              </button>
            );
          })}
        </div>
      )}
      {vista !== "dias" && (
        <div className="nc-cal-grade blocos">
          {Array.from({ length: 12 }, (_, i) => {
            const eMes = vista === "meses";
            const marcado = eMes ? i === mes : primeiroAno + i === ano;
            const atual = eMes ? i === hoje.getMonth() && ano === hoje.getFullYear() : primeiroAno + i === hoje.getFullYear();
            return (
              <button type="button" key={i} className={`${marcado ? "escolhido" : ""}${atual ? " hoje" : ""}`} tabIndex={marcado ? 0 : -1} data-foco={marcado || undefined}
                onClick={() => { irPara(emMeses(foco, eMes ? i - mes : (primeiroAno + i - ano) * 12)); vistaNova(eMes ? "dias" : "meses"); }}>
                {eMes ? nomeDoMes(i, true) : primeiroAno + i}
              </button>
            );
          })}
        </div>
      )}

      <div className="nc-cal-pe">
        <button type="button" onClick={() => { vistaNova("dias"); escolher(hoje); }}>Hoje</button>
        <button type="button" onClick={() => { vistaNova("dias"); escolher(dia(hoje, 1)); }}>Amanhã</button>
        <span className="nc-vao" />
        {a && <button type="button" onClick={() => mudar([null, null])}>Limpar</button>}
      </div>
      {periodo && <p className="nc-cal-dica">{!a ? "Escolha o primeiro dia." : !b ? `De ${data(a)}: escolha o último dia.` : `${data(a)} a ${data(b)}`}</p>}
    </div>,
    document.body,
  );
}
