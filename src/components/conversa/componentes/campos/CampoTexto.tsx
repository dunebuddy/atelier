export function CampoTexto({ valor, mudar, exemplo, linhas, tipo = "text", desligado, rotulo }: {
  valor: string; mudar: (v: string) => void; exemplo?: string; linhas?: number; tipo?: "text" | "email" | "password" | "number" | "url"; desligado?: boolean; rotulo: string;
}) {
  return linhas
    ? <textarea className="nc-campo" aria-label={rotulo} rows={linhas} value={valor} placeholder={exemplo} disabled={desligado} onChange={(e) => mudar(e.target.value)} />
    : <input className="nc-campo" aria-label={rotulo} type={tipo} value={valor} placeholder={exemplo} disabled={desligado} onChange={(e) => mudar(e.target.value)} />;
}
