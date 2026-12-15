import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { ChevronDown, GripVertical } from "lucide-react";

export interface SecaoLateral { id: string; icone: ReactNode; titulo: string; resumo?: ReactNode; /** o que ainda vale ver com ela recolhida */ agora?: ReactNode; corpo: ReactNode }

/** Uma lista de textos guardada neste computador, igual em todas as conversas abertas. */
export function useGuardada(chave: string) {
  const k = `atelier.conversa.${chave}`;
  const ler = useCallback((): string[] => {
    try {
      const v: unknown = JSON.parse(localStorage.getItem(k) ?? "[]");
      return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
    } catch { return []; }
  }, [k]);
  const [l, setL] = useState(ler);
  // outra conversa mudou: nesta janela pelo evento, nas outras pelo "storage"
  useEffect(() => {
    const f = (e: Event) => { if (!(e instanceof StorageEvent) || e.key === k) setL(ler()); };
    window.addEventListener(k, f);
    window.addEventListener("storage", f);
    return () => { window.removeEventListener(k, f); window.removeEventListener("storage", f); };
  }, [k, ler]);
  const mudar = useCallback((n: string[]) => {
    setL(n);
    try { localStorage.setItem(k, JSON.stringify(n)); } catch { return; }
    window.dispatchEvent(new Event(k));
  }, [k]);
  return [l, mudar] as const;
}

/** Um card só para tudo que aparece na lateral: recolhe pelo título e troca de lugar pelos pontinhos. */
export function Lateral({ secoes }: { secoes: SecaoLateral[] }) {
  const [ordem, setOrdem] = useGuardada("lateral.ordem");
  const [fechadas, setFechadas] = useGuardada("lateral.fechadas");
  // seção que ainda não está na ordem guardada (nova, ou escondida por estar vazia) entra no fim
  const ids = [...ordem, ...secoes.map((s) => s.id).filter((x) => !ordem.includes(x))];
  const lista = ids.map((x) => secoes.find((s) => s.id === x)).filter((s): s is SecaoLateral => !!s);
  const visiveis = useRef<string[]>([]);
  visiveis.current = lista.map((s) => s.id);

  // troca com a vizinha à vista; as escondidas (vazias agora) guardam o lugar delas
  const idsRef = useRef(ids);
  idsRef.current = ids;
  const trocar = (id: string, outro: string) => {
    const l = [...idsRef.current];
    const a = l.indexOf(id), b = l.indexOf(outro);
    if (a < 0 || b < 0) return;
    l.splice(a, 1);
    l.splice(b, 0, id);
    idsRef.current = l;
    visiveis.current = l.filter((x) => visiveis.current.includes(x));
    setOrdem(l);
  };

  const caixa = useRef<HTMLDivElement>(null);
  const [pega, setPega] = useState<string | null>(null);
  const card = (id: string) => caixa.current?.querySelector<HTMLElement>(`[data-secao="${id}"]`) ?? null;
  const arrastar = (id: string) => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const el = card(id)!;
    const pegou = e.clientY - el.getBoundingClientRect().top;
    let y = e.clientY;
    setPega(id);
    const por = () => {
      el.style.transform = "";
      const r = el.getBoundingClientRect();
      el.style.transform = `translateY(${y - pegou - r.top}px)`;
    };
    const mover = (ev: PointerEvent) => {
      y = ev.clientY;
      por();
      const i = visiveis.current.indexOf(id);
      const topo = y - pegou, fundo = topo + el.offsetHeight;
      const antes = visiveis.current[i - 1], depois = visiveis.current[i + 1];
      const meio = (x: string) => { const r = card(x)!.getBoundingClientRect(); return r.top + r.height / 2; };
      if (antes && topo < meio(antes)) trocar(id, antes);
      else if (depois && fundo > meio(depois)) trocar(id, depois);
      requestAnimationFrame(por);
    };
    const soltar = () => {
      window.removeEventListener("pointermove", mover);
      window.removeEventListener("pointerup", soltar);
      window.removeEventListener("pointercancel", soltar);
      requestAnimationFrame(() => { el.style.transform = ""; setPega(null); });
    };
    window.addEventListener("pointermove", mover);
    window.addEventListener("pointerup", soltar);
    window.addEventListener("pointercancel", soltar);
  };
  const teclas = (id: string) => (e: React.KeyboardEvent) => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
    e.preventDefault();
    const outro = visiveis.current[visiveis.current.indexOf(id) + (e.key === "ArrowUp" ? -1 : 1)];
    if (outro) { trocar(id, outro); requestAnimationFrame(() => card(id)?.querySelector<HTMLElement>(".cvs-pega")?.focus()); }
  };

  return (
    <div className={`cvs-lista${pega ? " arrastando" : ""}`} ref={caixa}>
      {lista.map((s) => {
        const aberta = !fechadas.includes(s.id);
        return (
          <section key={s.id} data-secao={s.id} className={`cvs${aberta ? " aberta" : ""}${pega === s.id ? " pega" : ""}`}>
            <div className="cvs-cab">
              <button className="cvs-pega" aria-label={`Mover ${s.titulo}`} title="Arraste para mudar a ordem (ou use as setas para cima e para baixo)" onPointerDown={arrastar(s.id)} onKeyDown={teclas(s.id)}><GripVertical size={13} /></button>
              <button className="cvs-titulo" aria-expanded={aberta} title={aberta ? "Recolher" : "Expandir"} onClick={() => setFechadas(aberta ? [...fechadas, s.id] : fechadas.filter((x) => x !== s.id))}>
                {s.icone}<b>{s.titulo}</b>
                <span className="cvs-resumo">{s.resumo}</span>
                <ChevronDown size={14} className="cvs-seta" />
              </button>
            </div>
            {aberta ? <div className="cvs-corpo">{s.corpo}</div> : s.agora && <div className="cvs-agora">{s.agora}</div>}
          </section>
        );
      })}
    </div>
  );
}
