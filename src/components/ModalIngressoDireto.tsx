import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, Smartphone, X } from "lucide-react";
import { api, type EstadoRedeUi, type EventoRedeTela, type PendenteAprovacaoUi } from "../api";
import { assinarEstadoRede, obterEstadoRede, obterSnapshotEstadoRede } from "../redeEstadoCompartilhado";
import { avisar, falhou } from "../ui";
import "../redeEstilos.css";

const METODO = "ingresso_direto";

function rotuloOs(os: string): string {
  if (!os) return "";
  if (os === "linux") return "Linux";
  if (os === "windows") return "Windows";
  if (os === "android") return "Android";
  if (os === "macos") return "macOS";
  return os;
}

/** `482917` → `482 917` (só para exibir; o valor conferido é o mesmo). */
function agruparSas(sas: string): string {
  const limpo = sas.replace(/\s+/g, "");
  return limpo.length === 6 ? `${limpo.slice(0, 3)} ${limpo.slice(3)}` : sas;
}

interface Liberacao {
  sessaoId: string;
  workspaces: string[];
}

/**
 * Pop-up global do ingresso direto (Nome/IP): quando um celular bate na porta, o "Aceitar" aparece em qualquer
 * tela, não só em Configurações → Warp. Fica montado na raiz do `App`.
 */
export function ModalIngressoDireto() {
  const [estado, setEstado] = useState<EstadoRedeUi | null>(() => obterSnapshotEstadoRede().estado);
  const [local, setLocal] = useState<PendenteAprovacaoUi | null>(null);
  const [dispensado, setDispensado] = useState<string | null>(null);
  const [marcados, setMarcados] = useState<string[]>([]);
  const [respondendo, setRespondendo] = useState(false);
  // Workspaces a liberar assim que o núcleo avisar o `device_id` do Companion recém-aprovado.
  const aLiberar = useRef<Liberacao | null>(null);

  useEffect(() => {
    const desassinar = assinarEstadoRede(setEstado);
    obterEstadoRede()
      .then(setEstado)
      .catch(() => {
        // Núcleo subindo ou Warp indisponível: o modal só não aparece
      });
    return desassinar;
  }, []);

  const liberarWorkspaces = useCallback(async (deviceId: string, nome: string, ids: string[]) => {
    try {
      await api.atualizarWorkspacesCompanion(deviceId, ids);
      avisar(
        `${nome} conectado. ${ids.length === 1 ? "1 Workspace liberado" : `${ids.length} Workspaces liberados`} agora, sem reconectar.`,
      );
    } catch {
      avisar(`${nome} conectado, mas não consegui liberar os Workspaces agora. Gerencie em Configurações → Warp.`);
    }
  }, []);

  useEffect(() => {
    const aoEvento = (e: Event) => {
      const ev = (e as CustomEvent<EventoRedeTela>).detail;
      if (!ev || ev.acao !== "rede") return;
      if (ev.evento === "pareamento_sas") {
        if (ev.lado !== "servidor" || ev.metodo !== METODO || !ev.sessao_id) return;
        aLiberar.current = null;
        setMarcados([]);
        setDispensado(null);
        setLocal({
          sessao_id: ev.sessao_id,
          metodo: METODO,
          sas: ev.sas ?? null,
          candidato_nome: ev.candidato_nome ?? "Novo aparelho",
          candidato_os: ev.candidato_os ?? "",
          papel: ev.papel ?? "companion",
          origem_ip: ev.origem_ip ?? null,
        });
      } else if (ev.evento === "pareamento_concluido") {
        if (ev.lado !== "servidor" || ev.metodo !== METODO) return;
        const lib = aLiberar.current;
        if (lib && ev.sessao_id !== lib.sessaoId) return;
        aLiberar.current = null;
        setLocal((atual) => (atual?.sessao_id === ev.sessao_id ? null : atual));
        const nome = ev.nome ?? "Aparelho";
        if (lib && lib.workspaces.length > 0 && ev.device_id) {
          void liberarWorkspaces(ev.device_id, nome, lib.workspaces);
        } else {
          avisar(`${nome} conectado ao Warp. Libere Workspaces em Configurações → Warp.`);
        }
      } else if (ev.evento === "pareamento_erro") {
        if (ev.lado !== "servidor" || ev.metodo !== METODO) return;
        if (aLiberar.current?.sessaoId === ev.sessao_id) aLiberar.current = null;
        setLocal((atual) => (atual?.sessao_id === ev.sessao_id ? null : atual));
      } else if (ev.evento === "pareamento_fechado") {
        aLiberar.current = null;
        setLocal(null);
      }
    };
    window.addEventListener("atelier:rede", aoEvento);
    return () => window.removeEventListener("atelier:rede", aoEvento);
  }, [liberarWorkspaces]);

  // O estado do núcleo cobre o caso do app abrir (ou a tela remontar) com um pedido já pendente.
  const doEstado = estado?.pareamento.pendente_aprovacao ?? null;
  const pedido: PendenteAprovacaoUi | null =
    doEstado?.metodo === METODO ? doEstado : local?.metodo === METODO ? local : null;
  const visivel = pedido !== null && pedido.sessao_id !== dispensado;

  const workspaces = useMemo(() => {
    if (!estado) return [];
    return estado.bancadas_rede
      .filter((b) => b.na_rede && !b.bancada_id.startsWith("local:"))
      .map((b) => ({ id: b.bancada_id, nome: b.nome }));
  }, [estado]);

  const responder = useCallback(
    async (aceito: boolean) => {
      if (!pedido) return;
      setRespondendo(true);
      aLiberar.current = aceito ? { sessaoId: pedido.sessao_id, workspaces: [...marcados] } : null;
      try {
        await api.redePareamentoConfirmarSas(pedido.sessao_id, aceito);
        if (aceito) {
          if (aLiberar.current?.sessaoId === pedido.sessao_id) {
            avisar("Aceito. Concluindo a conexão com o aparelho…");
          }
        } else {
          avisar("Pedido recusado.");
        }
        setLocal((atual) => (atual?.sessao_id === pedido.sessao_id ? null : atual));
        setDispensado(pedido.sessao_id);
        obterEstadoRede({ forcar: true }).then(setEstado).catch(() => {});
      } catch (err) {
        if (aLiberar.current?.sessaoId === pedido.sessao_id) aLiberar.current = null;
        falhou(err);
      } finally {
        setRespondendo(false);
      }
    },
    [pedido, marcados],
  );

  if (!visivel || !pedido) return null;

  const alternar = (id: string) =>
    setMarcados((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  const nome = pedido.candidato_nome || "Novo aparelho";

  return (
    <div className="modal-fundo dialogo-fundo" data-testid="modal-ingresso-direto">
      <div className="modal confirmar-workspace ingresso-direto" role="alertdialog" aria-label="Aparelho quer conectar ao Warp">
        <h3>
          <Smartphone size={16} style={{ verticalAlign: "-2px", marginRight: 6 }} />
          Aparelho quer conectar ao Warp
        </h3>
        <div className="rede-meta">
          <span>
            <strong>{nome}</strong>
            {pedido.candidato_os && ` (${rotuloOs(pedido.candidato_os)})`}
          </span>
          {pedido.origem_ip && <span className="selo cor-blue">IP {pedido.origem_ip}</span>}
          <span className="selo cor-purple">Companion</span>
        </div>
        {pedido.sas && (
          <div className="ingresso-direto-codigo" aria-label="Código de confirmação">
            <div className="rede-sas-digitos">{agruparSas(pedido.sas)}</div>
            <p className="dica">Confira se este código é o mesmo no celular antes de aceitar.</p>
          </div>
        )}
        {workspaces.length > 0 && (
          <fieldset className="ingresso-direto-ws">
            <legend>Liberar já ao aceitar (opcional)</legend>
            {workspaces.map((w) => (
              <label key={w.id}>
                <input type="checkbox" checked={marcados.includes(w.id)} onChange={() => alternar(w.id)} disabled={respondendo} />
                <span>{w.nome}</span>
              </label>
            ))}
            <p className="dica">Sem marcar nada o celular conecta e espera. Você libera depois em Configurações → Warp.</p>
          </fieldset>
        )}
        <div className="ca-acoes">
          <button type="button" className="btn perigo" disabled={respondendo} onClick={() => void responder(false)}>
            <X size={14} /> Recusar
          </button>
          <button type="button" className="btn primario" autoFocus disabled={respondendo} onClick={() => void responder(true)}>
            <Check size={14} /> Aceitar
          </button>
        </div>
      </div>
    </div>
  );
}
