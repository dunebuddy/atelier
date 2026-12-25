import { useEffect, useState } from "react";
import { tamanho } from "./Aposentar";
import { falhou } from "../ui";

/** Arquivo grande (> 5 MB) listado antes de aposentar a conversa. */
export interface ArquivoGrandeConversa {
  caminho: string;
  bytes: number;
}

/** Resumo retornado pela análise prévia de aposentadoria de uma conversa. */
export interface AnaliseAposentarConversa {
  conversa_id?: number;
  conversa_uuid?: string;
  titulo?: string;
  agente?: string;
  total_eventos?: number;
  bytes_banco: number;
  bytes_saidas_ferramentas: number;
  bytes_pasta: number;
  arquivos?: number;
  grandes: ArquivoGrandeConversa[];
  limite?: number;
  filhas: number;
}

/** Opções escolhidas pelo usuário ao confirmar a aposentadoria da conversa. */
export interface OpcoesAposentarConversa {
  descartar_saidas_ferramentas: boolean;
  lixeira_arquivos: string[];
}

export interface PropsAposentarConversa {
  titulo: string;
  analise: AnaliseAposentarConversa;
  aoConfirmar: (opcoes: OpcoesAposentarConversa) => void | Promise<void>;
  aoFechar: () => void;
}

/**
 * Modal de confirmação para aposentar uma conversa antiga (cold storage).
 * Mostra o espaço liberado no banco e na pasta de arquivos, opção para descartar saídas brutas
 * de comandos/ferramentas e seleção de anexos grandes (> 5 MB) para enviar à Lixeira.
 */
export function AposentarConversa({ titulo, analise, aoConfirmar, aoFechar }: PropsAposentarConversa) {
  const [descartarSaidas, setDescartarSaidas] = useState(false);
  const [remover, setRemover] = useState<Set<string>>(new Set());
  const [indo, setIndo] = useState(false);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !indo) aoFechar();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [indo, aoFechar]);

  const grandes = analise.grandes ?? [];
  const totalBytes = analise.bytes_banco + analise.bytes_pasta;
  const bytesLixeira = grandes.filter((g) => remover.has(g.caminho)).reduce((s, g) => s + g.bytes, 0);
  const limite = analise.limite ?? 5 * 1024 * 1024;
  const tituloExibir = (titulo || analise.titulo || "esta conversa").trim();

  const alternarLixeira = (caminho: string) =>
    setRemover((atual) => {
      const proximo = new Set(atual);
      if (proximo.has(caminho)) proximo.delete(caminho);
      else proximo.add(caminho);
      return proximo;
    });

  const confirmar = async () => {
    setIndo(true);
    try {
      await aoConfirmar({
        descartar_saidas_ferramentas: descartarSaidas,
        lixeira_arquivos: [...remover],
      });
      aoFechar();
    } catch (e) {
      setIndo(false);
      falhou(e);
    }
  };

  return (
    <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && !indo && aoFechar()}>
      <div className="modal confirmar-workspace aposentar" role="dialog" aria-label="Aposentar conversa">
        <h3>Aposentar “{tituloExibir}”</h3>

        <p>
          Esta conversa ocupa <strong>{tamanho(totalBytes)}</strong> no workspace
          {" "}({tamanho(analise.bytes_banco)} no banco
          {analise.bytes_pasta > 0 ? ` + ${tamanho(analise.bytes_pasta)} em anexos` : ""}).
          {analise.filhas > 0 && (
            <>
              {" "}Também inclui{" "}
              <strong>
                {analise.filhas} subtarefa{analise.filhas === 1 ? "" : "s"}
              </strong>{" "}
              no mesmo pacote.
            </>
          )}
        </p>

        <p className="dica">
          <strong>Arquivar</strong> continua existindo se você quiser só esconder a conversa da lista rapidamente.
          {" "}<strong>Aposentar</strong> libera espaço no banco e compacta o histórico, uma cópia em Markdown legível
          e os anexos em <code>aposentados/</code> — tudo continua pesquisável e pode ser restaurado quando quiser.
        </p>

        {analise.bytes_saidas_ferramentas > 0 && (
          <div style={{ margin: "10px 0" }}>
            <label style={{ display: "flex", alignItems: "flex-start", gap: 8, cursor: "pointer", fontSize: 13 }}>
              <input
                type="checkbox"
                checked={descartarSaidas}
                onChange={(e) => setDescartarSaidas(e.target.checked)}
                disabled={indo}
                style={{ marginTop: 2 }}
              />
              <span>
                Descartar saídas brutas de comandos (economiza ~{tamanho(analise.bytes_saidas_ferramentas)})
              </span>
            </label>
            <p className="dica" style={{ marginTop: 4, marginLeft: 22 }}>
              Mantém o texto da conversa e os metadados das ferramentas executadas, removendo apenas a saída bruta de terminal.
            </p>
          </div>
        )}

        {grandes.length > 0 && (
          <>
            <p className="aposentar-aviso">
              {grandes.length === 1 ? "Um arquivo passa" : `${grandes.length} arquivos passam`} de {tamanho(limite)}.
              Os marcados vão para a Lixeira em vez de entrar no zip.
            </p>
            <ul className="aposentar-grandes">
              {grandes.map((g) => (
                <li key={g.caminho}>
                  <label>
                    <input
                      type="checkbox"
                      checked={remover.has(g.caminho)}
                      onChange={() => alternarLixeira(g.caminho)}
                      disabled={indo}
                    />
                    <span className="aposentar-nome" title={g.caminho}>{g.caminho}</span>
                    <span className="aposentar-tam">{tamanho(g.bytes)}</span>
                  </label>
                </li>
              ))}
            </ul>
            {remover.size > 0 && (
              <p className="dica">
                Para a Lixeira: {remover.size} arquivo{remover.size === 1 ? "" : "s"}, {tamanho(bytesLixeira)}.
              </p>
            )}
          </>
        )}

        <div className="ca-acoes">
          <button className="btn" onClick={aoFechar} disabled={indo}>Cancelar</button>
          <button className="btn primario" autoFocus onClick={confirmar} disabled={indo}>
            {indo ? "Compactando…" : "Aposentar e compactar"}
          </button>
        </div>
      </div>
    </div>
  );
}
