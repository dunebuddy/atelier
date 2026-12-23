// Componentes estruturais reutilizáveis das Configurações: cabeçalho de seção, selo de escopo,
// cartões agrupados, linhas de ajuste e abas internas.
import type { ReactNode } from "react";
import { Laptop, Package, User } from "lucide-react";
import type { EscopoSecao } from "./mapaConfig";

export function SeloEscopo({
  escopo,
  nomeWorkspace,
  compacto = false,
}: {
  escopo: EscopoSecao;
  nomeWorkspace?: string | null;
  compacto?: boolean;
}) {
  if (escopo === "pessoal") {
    return (
      <span
        className={`cfg-selo pessoal${compacto ? " compacto" : ""}`}
        title="Preferência pessoal · acompanha suas máquinas quando a sincronização estiver ligada"
      >
        <User size={compacto ? 11 : 12} />
        <span>{compacto ? "Preferência" : "Preferência pessoal"}</span>
      </span>
    );
  }
  if (escopo === "workspace") {
    return (
      <span
        className={`cfg-selo workspace${compacto ? " compacto" : ""}`}
        title={nomeWorkspace ? `Vale apenas para o workspace ${nomeWorkspace}` : "Vale apenas para o workspace ativo"}
      >
        <Package size={compacto ? 11 : 12} />
        <span>Deste workspace</span>
      </span>
    );
  }
  return (
    <span
      className={`cfg-selo maquina${compacto ? " compacto" : ""}`}
      title="Configuração local · vale apenas para este computador"
    >
      <Laptop size={compacto ? 11 : 12} />
      <span>Desta máquina</span>
    </span>
  );
}

export function CabecaSecao({
  titulo,
  subtitulo,
  escopo,
  nomeWorkspace,
  acoes,
}: {
  titulo: string;
  subtitulo?: string;
  escopo: EscopoSecao;
  nomeWorkspace?: string | null;
  acoes?: ReactNode;
}) {
  return (
    <header className="cfg-cabeca">
      <div className="cfg-cabeca-topo">
        <h2 className="cfg-titulo">{titulo}</h2>
        <div className="cfg-cabeca-dir">
          {acoes}
          <SeloEscopo escopo={escopo} nomeWorkspace={nomeWorkspace} />
        </div>
      </div>
      {subtitulo && <p className="cfg-subtitulo">{subtitulo}</p>}
    </header>
  );
}

export function BlocoConfig({
  titulo,
  descricao,
  acoes,
  alvo,
  semPreenchimento = false,
  className = "",
  children,
}: {
  titulo?: string;
  descricao?: string;
  acoes?: ReactNode;
  alvo?: string;
  semPreenchimento?: boolean;
  className?: string;
  children: ReactNode;
}) {
  return (
    <section
      className={`cfg-bloco${semPreenchimento ? " sem-pad" : ""}${className ? ` ${className}` : ""}`}
      data-alvo={alvo ?? titulo}
    >
      {(titulo || descricao || acoes) && (
        <div className="cfg-bloco-cabeca">
          <div className="cfg-bloco-texto">
            {titulo && <h3 className="cfg-bloco-titulo">{titulo}</h3>}
            {descricao && <p className="cfg-bloco-desc">{descricao}</p>}
          </div>
          {acoes && <div className="cfg-bloco-acoes">{acoes}</div>}
        </div>
      )}
      <div className="cfg-bloco-corpo">{children}</div>
    </section>
  );
}

export function LinhaConfig({
  rotulo,
  descricao,
  alvo,
  children,
}: {
  rotulo: ReactNode;
  descricao?: ReactNode;
  alvo?: string;
  children: ReactNode;
}) {
  return (
    <div className="cfg-linha" data-alvo={alvo ?? (typeof rotulo === "string" ? rotulo : undefined)}>
      <div className="cfg-linha-info">
        <div className="cfg-linha-rotulo">{rotulo}</div>
        {descricao && <div className="cfg-linha-desc">{descricao}</div>}
      </div>
      <div className="cfg-linha-controle">{children}</div>
    </div>
  );
}

export function AbasConfig<T extends string>({
  abas,
  ativa,
  aoMudar,
}: {
  abas: { id: T; rotulo: string; icone?: ReactNode; conta?: number }[];
  ativa: T;
  aoMudar: (id: T) => void;
}) {
  return (
    <div className="cfg-abas" role="tablist">
      {abas.map((a) => (
        <button
          key={a.id}
          type="button"
          role="tab"
          aria-selected={ativa === a.id}
          className={`cfg-aba${ativa === a.id ? " ativa" : ""}`}
          onClick={() => aoMudar(a.id)}
        >
          {a.icone}
          <span>{a.rotulo}</span>
          {a.conta != null && <span className="cfg-aba-conta">{a.conta}</span>}
        </button>
      ))}
    </div>
  );
}
