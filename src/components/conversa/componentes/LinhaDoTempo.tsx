import type { Cor } from "./Etiquetas";

export interface Acontecimento { quando: string; titulo: string; texto?: string; cor?: Cor }

export function LinhaDoTempo({ itens }: { itens: Acontecimento[] }) {
  return (
    <ol className="nc-tempo">
      {itens.map((a, i) => (
        <li key={i}>
          <time>{a.quando}</time>
          <i style={a.cor ? { background: `var(--t-${a.cor})` } : undefined} />
          <div><b>{a.titulo}</b>{a.texto && <p>{a.texto}</p>}</div>
        </li>
      ))}
    </ol>
  );
}
