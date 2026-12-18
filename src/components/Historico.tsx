import { useCallback, useEffect, useState } from "react";
import { AlertTriangle, Check, History, RotateCcw, X } from "lucide-react";
import { api, Versao } from "../api";
import { avisar, falhou } from "../ui";
import { dataHora } from "../visao";
import "../redeEstilos.css";

/** Versões anteriores de um texto (corpo do item ou nota), com prévia, resolução de conflito e restaurar. */
export function Historico({
  alvo, id, atual, aoFechar, aoRestaurar,
}: {
  alvo: "item" | "nota";
  id: number;
  atual: string;
  aoFechar: () => void;
  aoRestaurar: () => void;
}) {
  const [versoes, setVersoes] = useState<Versao[] | null>(null);
  const [sel, setSel] = useState<number | null>(null);
  const [resolvendo, setResolvendo] = useState(false);

  const carregar = useCallback((manterSel?: number | null) => {
    (alvo === "item" ? api.versoesItem(id) : api.versoesNota(id))
      .then((v) => {
        setVersoes(v);
        if (manterSel !== undefined) {
          setSel(manterSel);
          return;
        }
        const primeiroConflito = v.find((x) => x.conflito);
        setSel(primeiroConflito?.id ?? v[0]?.id ?? null);
      })
      .catch(falhou);
  }, [alvo, id]);

  useEffect(() => {
    carregar();
  }, [carregar]);

  useEffect(() => {
    const f = (e: KeyboardEvent) => e.key === "Escape" && aoFechar();
    window.addEventListener("keydown", f);
    return () => window.removeEventListener("keydown", f);
  }, [aoFechar]);

  const escolhida = versoes?.find((v) => v.id === sel);

  const restaurar = async (v: Versao) => {
    setResolvendo(true);
    try {
      await api.restaurarVersao(v.id);
      if (v.conflito) {
        window.dispatchEvent(new CustomEvent("atelier:rede", { detail: { evento: "sync_p1" } }));
        avisar("Versão restaurada e conflito resolvido.");
      } else {
        avisar("Versão restaurada.");
      }
      aoRestaurar();
      aoFechar();
    } catch (e) {
      falhou(e);
    } finally {
      setResolvendo(false);
    }
  };

  const dispensar = async (v: Versao) => {
    setResolvendo(true);
    try {
      await api.dispensarConflito(v.id);
      window.dispatchEvent(new CustomEvent("atelier:rede", { detail: { evento: "sync_p1" } }));
      avisar("Conflito dispensado. A versão continua preservada no histórico.");
      aoRestaurar();
      carregar(v.id);
    } catch (e) {
      falhou(e);
    } finally {
      setResolvendo(false);
    }
  };

  return (
    <div className="modal-fundo" onMouseDown={(e) => e.target === e.currentTarget && aoFechar()}>
      <div className="modal historico">
        <nav className="config-nav">
          <div className="config-nav-titulo"><History size={12} /> Versões</div>
          <button className={sel === null ? "ativo" : ""} onClick={() => setSel(null)}>
            <span className="hv-rotulo">Atual</span>
          </button>
          {versoes?.map((v) => (
            <button
              key={v.id}
              className={`${sel === v.id ? "ativo" : ""}${v.conflito ? " hv-conflito" : ""}`.trim()}
              onClick={() => setSel(v.id)}
            >
              <span className="hv-item-topo">
                <span className="hv-rotulo">{dataHora(v.criado_em)}</span>
                {v.conflito && <span className="selo cor-yellow hv-badge-conflito">⚠ Conflito</span>}
              </span>
              <span className="hv-autor">
                {v.conflito
                  ? v.conflito_origem
                    ? `origem: ${v.conflito_origem} · ${v.autor}`
                    : `conflito salvo · ${v.autor}`
                  : `substituída por ${v.autor}`}
              </span>
            </button>
          ))}
          {versoes && versoes.length === 0 && <div className="agente-nota" style={{ padding: 8 }}>Ainda não há versões anteriores.</div>}
        </nav>
        <section className="config-corpo">
          <button className="btn-icone fechar" onClick={aoFechar} title="Fechar (Esc)"><X size={17} /></button>
          <h3>
            {escolhida
              ? escolhida.conflito
                ? `Versão em conflito (${dataHora(escolhida.criado_em)})`
                : `Como estava antes de ${dataHora(escolhida.criado_em)}`
              : "Texto atual"}
          </h3>
          {escolhida?.conflito ? (
            <div className="hv-alerta-conflito" role="status">
              <AlertTriangle size={15} />
              <span>
                Edição concorrente salva sem perda de texto
                {escolhida.conflito_origem ? ` (origem: ${escolhida.conflito_origem})` : ""}. Escolha se quer
                restaurar esta versão ou manter o texto atual.
              </span>
            </div>
          ) : (
            <p className="dica">
              Uma versão é guardada cada vez que alguém volta a editar depois de uma pausa. Restaurar não perde nada: o
              texto atual também vira versão.
            </p>
          )}
          <pre className="hv-previa">{escolhida ? escolhida.conteudo : atual || "(vazio)"}</pre>
          {escolhida && (
            <div className="hv-acoes-conflito">
              <button
                type="button"
                className="btn primario"
                disabled={resolvendo}
                onClick={() => restaurar(escolhida)}
              >
                <RotateCcw size={14} /> Restaurar esta versão
              </button>
              {escolhida.conflito && (
                <button
                  type="button"
                  className="btn"
                  disabled={resolvendo}
                  onClick={() => dispensar(escolhida)}
                >
                  <Check size={14} /> Manter texto atual (dispensar conflito)
                </button>
              )}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
