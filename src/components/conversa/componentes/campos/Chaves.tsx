/** Liga e desliga, uma chave por linha. */
export function Chaves({ valor, mudar, opcoes, desligado }: {
  valor: string[]; mudar: (v: string[]) => void; opcoes: { valor: string; titulo: string; descricao?: string }[]; desligado?: boolean;
}) {
  return (
    <div className="nc-chaves">
      {opcoes.map((o) => {
        const ligada = valor.includes(o.valor);
        return (
          <button type="button" key={o.valor} role="switch" aria-checked={ligada} disabled={desligado}
            onClick={() => mudar(ligada ? valor.filter((x) => x !== o.valor) : [...valor, o.valor])}>
            <span className="nc-opcao-texto"><b>{o.titulo}</b>{o.descricao && <span>{o.descricao}</span>}</span>
            <i className={ligada ? "ligada" : ""} />
          </button>
        );
      })}
    </div>
  );
}
