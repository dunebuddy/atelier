export function Deslizante({ valor, mudar, min, max, passo = 1, degraus, desligado, rotulo }: {
  valor: number; mudar: (v: number) => void; min: number; max: number; passo?: number; degraus?: boolean; desligado?: boolean; rotulo: string;
}) {
  return (
    <div className="nc-deslizante">
      <div>
        <input type="range" aria-label={rotulo} min={min} max={max} step={passo} value={valor} disabled={desligado} onChange={(e) => mudar(+e.target.value)}
          style={{ "--cheio": `${((valor - min) / (max - min)) * 100}%` } as React.CSSProperties} />
        {degraus && <span className="nc-degraus">{Array.from({ length: Math.round((max - min) / passo) + 1 }, (_, i) => <i key={i}>{min + i * passo}</i>)}</span>}
      </div>
      <b>{valor.toLocaleString("pt-BR")}</b>
    </div>
  );
}
