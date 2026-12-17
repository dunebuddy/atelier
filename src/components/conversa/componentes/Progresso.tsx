export function Progresso({ titulo, feito, total, nota, estado = "andando" }: {
  titulo: string; feito: number; total: number; nota?: string; estado?: "andando" | "pronto" | "falhou";
}) {
  return (
    <div className={`nc-progresso ${estado}`}>
      <div><b>{titulo}</b><span>{feito} de {total}</span></div>
      <div className="nc-progresso-trilho" role="progressbar" aria-valuenow={feito} aria-valuemin={0} aria-valuemax={total} aria-label={titulo}>
        <i style={{ width: `${(feito / total) * 100}%` }} />
      </div>
      {nota && <span className="nc-fraco">{nota}</span>}
    </div>
  );
}
