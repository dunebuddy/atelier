import { Check } from "lucide-react";

export interface DadosOpcao { valor: string; titulo: string; descricao?: string }

/** Uma linha de escolha: a marca (redonda para uma só, quadrada para várias), o título e a explicação. */
export function Opcao({ o, marcada, multipla, desligada, aoClicar }: {
  o: DadosOpcao; marcada: boolean; multipla?: boolean; desligada?: boolean; aoClicar: () => void;
}) {
  return (
    <button type="button" className={`nc-opcao${marcada ? " marcada" : ""}`} role={multipla ? "checkbox" : "radio"} aria-checked={marcada} disabled={desligada} onClick={aoClicar}>
      <span className={`nc-marca${multipla ? " quadrada" : ""}`}>{marcada && <Check size={11} strokeWidth={3.5} />}</span>
      <span className="nc-opcao-texto"><b>{o.titulo}</b>{o.descricao && <span>{o.descricao}</span>}</span>
    </button>
  );
}
