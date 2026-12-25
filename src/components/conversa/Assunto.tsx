// Componentes visuais da divisão de conversa por assunto (issue #72):
// - DivisorAssunto: linha horizontal discreta marcando a abertura de um novo assunto.
// - CartaoSugestaoAssunto: faixa leve e não intrusiva para o usuário aceitar ou recusar uma sugestão do agente.
import { Bookmark, Split, Undo2 } from "lucide-react";
import "./assunto.css";

export interface DivisorAssuntoProps {
  nome: string;
  desfeito?: boolean;
  onDesfazer?: () => void;
}

export type EstadoSugestaoAssunto = "aberta" | "aceita" | "recusada";

export interface CartaoSugestaoAssuntoProps {
  nome: string;
  motivo?: string;
  estado: EstadoSugestaoAssunto | string;
  onDividir: () => void;
  onContinuarJunto: () => void;
}

/** Linha horizontal que marca o início de um novo assunto na conversa. */
export function DivisorAssunto({ nome, desfeito, onDesfazer }: DivisorAssuntoProps) {
  if (desfeito) return null;

  return (
    <div className="cv-assunto-divisor" role="separator" aria-label={`Assunto: ${nome}`}>
      <span className="linha" aria-hidden="true" />
      <span className="cv-assunto-pilula">
        <Bookmark size={12} className="cv-assunto-icone" aria-hidden="true" />
        <span className="cv-assunto-nome">{nome}</span>
        {onDesfazer && (
          <button
            type="button"
            className="cv-assunto-desfazer"
            onClick={onDesfazer}
            title="Desfazer divisão de assunto"
          >
            <Undo2 size={11} aria-hidden="true" />
            <span>Desfazer</span>
          </button>
        )}
      </span>
      <span className="linha" aria-hidden="true" />
    </div>
  );
}

/** Cartão discreto exibido quando o agente sugere dividir a conversa em um novo assunto. */
export function CartaoSugestaoAssunto({
  nome,
  motivo,
  estado,
  onDividir,
  onContinuarJunto,
}: CartaoSugestaoAssuntoProps) {
  if (estado !== "aberta") return null;

  const motivoLimpo = motivo?.trim();

  return (
    <div className="cv-assunto-sugestao" role="region" aria-label={`Sugestão de novo assunto: ${nome}`}>
      <div className="cv-assunto-sugestao-corpo">
        <span className="cv-assunto-sugestao-icone" aria-hidden="true">
          <Split size={14} />
        </span>
        <div className="cv-assunto-sugestao-texto">
          <div className="cv-assunto-sugestao-titulo">
            Mudança de assunto sugerida: <strong>{nome}</strong>
          </div>
          {motivoLimpo && <div className="cv-assunto-sugestao-motivo">{motivoLimpo}</div>}
        </div>
      </div>
      <div className="cv-assunto-sugestao-acoes">
        <button type="button" className="cv-assunto-btn-primario" onClick={onDividir}>
          Dividir aqui
        </button>
        <button type="button" className="cv-assunto-btn-secundario" onClick={onContinuarJunto}>
          Continuar junto
        </button>
      </div>
    </div>
  );
}
