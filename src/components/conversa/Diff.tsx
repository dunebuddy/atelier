// O diff do chat: o das edições de arquivo do agente e o do componente `BeforeAfter`. O mesmo desenho nos dois.
import type { LinhaDiff } from "./diff";

export function Diff({ linhas, quebra }: { linhas: LinhaDiff[]; /** texto corrido: a linha comprida quebra */ quebra?: boolean }) {
  return (
    <pre className={`cv-diff${quebra ? " quebra" : ""}`}>
      {linhas.map((l, i) => l.tipo === "…"
        ? <div key={i} className="pulo">⋯</div>
        : <div key={i} className={l.tipo === "+" ? "mais" : l.tipo === "-" ? "menos" : ""}><span>{l.tipo}</span>{l.texto}</div>)}
    </pre>
  );
}

export function Stat({ mais, menos }: { mais: number; menos: number }) {
  return <span className="cv-diffstat">{mais > 0 && <b className="mais">+{mais}</b>} {menos > 0 && <b className="menos">−{menos}</b>}</span>;
}
