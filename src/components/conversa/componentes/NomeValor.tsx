export interface Par { nome: string; valor: string; numero?: boolean }

export function NomeValor({ linhas, cabecalho, rodape, compacta }: { linhas: Par[]; cabecalho?: Par; rodape?: Par; compacta?: boolean }) {
  const linha = (p: Par, classe: string, i: number) => (
    <div key={i} className={classe}><span>{p.nome}</span><span className={p.numero ? "num" : ""}>{p.valor}</span></div>
  );
  return (
    <div className={`nc-pares${compacta ? " compacta" : ""}`}>
      {cabecalho && linha(cabecalho, "cab", -1)}
      {linhas.map((l, i) => linha(l, "", i))}
      {rodape && linha(rodape, "total", -2)}
    </div>
  );
}
