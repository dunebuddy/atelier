import { useEffect, useState } from "react";
import { AlertTriangle, BellRing, FolderOpen, Laptop, Loader2, Monitor } from "lucide-react";
import { formatarBytes, type PreChecagemAssumirUi } from "../../api";
import {
  alertaAtivoParaPeer,
  assinarAlertasTela,
  dispensarAlertaPeer,
  type AlertaTelaRemota,
} from "../../telaAtencao";
import { abrir } from "../../ui";

export interface FaixaBastaoRemotoProps {
  pre: PreChecagemAssumirUi | null;
  carregandoPre: boolean;
  assumindo: boolean;
  fallbackNome: string;
  fallbackOnline: boolean;
  turnoOcupado: boolean;
  cwdMapeado: string;
  setCwdMapeado: (v: string) => void;
  onEscolherPasta: () => void;
  onAssumir: (cwdLocal?: string, opcoes?: { forcar_parar?: boolean; forcar_offline?: boolean }) => void;
  /** Opcional: ID do par mandatário enquanto `pre` ainda está carregando. */
  mandatarioDeviceId?: string | null;
  /** Callback ao abrir a tela remota do mandatário (padrão: abre Portal de Tela ao lado). */
  onAbrirTela?: (deviceId: string, nome: string) => void;
}

function rotuloOsCurto(os: string): string {
  const s = os.trim().toLowerCase();
  if (s === "linux") return "Linux";
  if (s === "windows") return "Windows";
  if (s === "macos") return "macOS";
  if (s === "android") return "Android";
  return os;
}

/**
 * Faixa compacta de Bastão remoto / Assumir aqui (sem modal), logo abaixo do cabeçalho da conversa.
 * Evolução (#150): inclui botão discreto "Ver tela" quando o mandatário está online e destaque 1-clique
 * "Abrir tela" quando há alerta de atenção ativo para o mandatário em `telaAtencao.ts`.
 */
export function FaixaBastaoRemoto({
  pre,
  carregandoPre,
  assumindo,
  fallbackNome,
  fallbackOnline,
  turnoOcupado,
  cwdMapeado,
  setCwdMapeado,
  onEscolherPasta,
  onAssumir,
  mandatarioDeviceId,
  onAbrirTela,
}: FaixaBastaoRemotoProps) {
  const deviceId = pre?.mandatario_device_id?.trim() || mandatarioDeviceId?.trim() || null;
  const nome = pre?.mandatario_nome?.trim() || fallbackNome;
  const online = pre ? pre.mandatario_online : fallbackOnline;

  const [alertaAtivo, setAlertaAtivo] = useState<AlertaTelaRemota | null>(() =>
    alertaAtivoParaPeer(deviceId),
  );

  useEffect(() => {
    setAlertaAtivo(alertaAtivoParaPeer(deviceId));
    return assinarAlertasTela(() => {
      setAlertaAtivo(alertaAtivoParaPeer(deviceId));
    });
  }, [deviceId]);

  const trocaOs = Boolean(pre?.ultimo_os && pre?.os_atual && pre.ultimo_os !== pre.os_atual);
  const baixando = pre && pre.arquivos_baixando.qtd > 0 ? pre.arquivos_baixando : null;
  const bloqueadoSemCwd = Boolean(
    pre && (!pre.cli_ok || pre.mcps_faltando.length > 0 || (pre.motivo_bloqueio && !pre.precisa_mapear_cwd)),
  );
  const precisaMapear = Boolean(pre?.precisa_mapear_cwd);
  const bloqueadoBotao = assumindo || carregandoPre || bloqueadoSemCwd;
  const mostrarForcarParar = Boolean(online && turnoOcupado && !bloqueadoSemCwd);
  const podeVerTela = Boolean(online && deviceId);
  const mostrarAlerta = Boolean(online && alertaAtivo && deviceId);

  const abrirTelaMandatario = () => {
    if (!deviceId) return;
    dispensarAlertaPeer(deviceId);
    if (onAbrirTela) {
      onAbrirTela(deviceId, nome);
    } else {
      abrir({ v: "tela", peer: deviceId, nome }, true, true);
    }
  };

  return (
    <div
      className={`cv-bastao${online ? "" : " offline"}${bloqueadoSemCwd ? " bloqueado" : ""}`}
      style={
        mostrarAlerta
          ? {
              background: "var(--c-yellow)",
              borderBottomColor: "var(--b-yellow)",
            }
          : undefined
      }
      role="region"
      aria-label="Conversa em outro computador"
    >
      <div className="cv-bastao-topo">
        <span className={`cv-bastao-ponto${online ? " online" : ""}`} aria-hidden="true" />
        <Laptop size={13} />
        <span className="cv-bastao-status">
          {online ? (
            <>
              Rodando em <b>{nome}</b>
            </>
          ) : (
            <>
              Em <b>{nome}</b> (offline)
            </>
          )}
        </span>
        {trocaOs && pre && (
          <span
            className="cv-bastao-tag"
            title={`Troca de sistema operacional ao assumir: ${rotuloOsCurto(pre.ultimo_os)} → ${rotuloOsCurto(pre.os_atual)}`}
          >
            {rotuloOsCurto(pre.ultimo_os)} ↔ {rotuloOsCurto(pre.os_atual)}
          </span>
        )}
        {baixando && (
          <span
            className="cv-bastao-tag baixar"
            title={`${baixando.qtd} arquivo(s) da bancada ainda baixando (${formatarBytes(baixando.bytes)})`}
          >
            ! {baixando.qtd} · {formatarBytes(baixando.bytes)} ↓
          </span>
        )}
        <span style={{ flex: 1 }} />
        {podeVerTela && !mostrarAlerta && (
          <button
            type="button"
            className="cv-aviso-botao"
            onClick={abrirTelaMandatario}
            title={`Abrir tela remota de ${nome} ao lado`}
            style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
          >
            <Monitor size={12} /> Ver tela
          </button>
        )}
        {!precisaMapear && mostrarForcarParar && (
          <button
            type="button"
            className="cv-aviso-botao"
            disabled={bloqueadoBotao}
            title="Interrompe o turno em execução no outro computador e assume a conversa aqui"
            onClick={() => onAssumir(undefined, { forcar_parar: true })}
          >
            {assumindo ? (
              <>
                <Loader2 size={12} className="cv-gira" /> Assumindo…
              </>
            ) : (
              "Forçar parada e assumir"
            )}
          </button>
        )}
        {!precisaMapear && (
          <button
            type="button"
            className="cv-botao cv-bastao-btn"
            disabled={bloqueadoBotao}
            title={
              pre?.motivo_bloqueio ??
              (online
                ? "Assumir o controle desta conversa neste computador"
                : "Assumir esta conversa localmente (modo offline)")
            }
            onClick={() => onAssumir()}
          >
            {assumindo ? (
              <>
                <Loader2 size={12} className="cv-gira" /> Assumindo…
              </>
            ) : (
              "Assumir aqui"
            )}
          </button>
        )}
      </div>

      {mostrarAlerta && alertaAtivo && (
        <div
          role="status"
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "6px 10px",
            borderRadius: 7,
            background: "var(--bg-elev)",
            border: "1px solid var(--b-yellow)",
            color: "var(--texto)",
          }}
        >
          <BellRing size={14} style={{ color: "var(--t-yellow)", flexShrink: 0 }} />
          <span style={{ flex: 1, fontSize: 12.5, lineHeight: 1.35 }}>
            <strong>{alertaAtivo.device_nome || nome}</strong>:{" "}
            {alertaAtivo.resumo || "pede atenção na tela remota."}
          </span>
          <button
            type="button"
            className="btn primario"
            onClick={abrirTelaMandatario}
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 5,
              padding: "4px 10px",
              fontSize: 12,
              flexShrink: 0,
            }}
            title={`Abrir tela remota de ${nome} em 1 clique`}
          >
            <Monitor size={12} /> Abrir tela
          </button>
        </div>
      )}

      {precisaMapear && pre && (
        <form
          className="cv-bastao-cwd"
          onSubmit={(e) => {
            e.preventDefault();
            if (cwdMapeado.trim() && !assumindo && pre.cli_ok && pre.mcps_faltando.length === 0) {
              onAssumir(cwdMapeado.trim());
            }
          }}
        >
          <span className="cv-bastao-cwd-label" title={pre.cwd_origem ?? undefined}>
            Pasta de origem <code>{pre.cwd_origem}</code> não existe aqui — mapeie uma vez:
          </span>
          <div className="cv-bastao-cwd-linha">
            <input
              type="text"
              className="cv-bastao-cwd-input"
              placeholder="Caminho da pasta local equivalente…"
              value={cwdMapeado}
              disabled={assumindo}
              onChange={(e) => setCwdMapeado(e.target.value)}
            />
            <button
              type="button"
              className="cv-aviso-botao"
              disabled={assumindo}
              onClick={onEscolherPasta}
              title="Selecionar pasta neste computador"
            >
              <FolderOpen size={12} /> Escolher pasta…
            </button>
            {mostrarForcarParar && (
              <button
                type="button"
                className="cv-aviso-botao"
                disabled={assumindo || !cwdMapeado.trim() || !pre.cli_ok || pre.mcps_faltando.length > 0}
                title="Mapeia a pasta, interrompe o turno em execução no outro computador e assume aqui"
                onClick={() => onAssumir(cwdMapeado.trim(), { forcar_parar: true })}
              >
                Forçar parada e assumir
              </button>
            )}
            <button
              type="submit"
              className="cv-botao cv-bastao-btn"
              disabled={assumindo || !cwdMapeado.trim() || !pre.cli_ok || pre.mcps_faltando.length > 0}
            >
              {assumindo ? (
                <>
                  <Loader2 size={12} className="cv-gira" /> Assumindo…
                </>
              ) : (
                "Mapear e assumir"
              )}
            </button>
          </div>
        </form>
      )}

      {bloqueadoSemCwd && pre && (
        <div className="cv-bastao-alerta erro" role="alert">
          <AlertTriangle size={13} />
          <span>
            {pre.motivo_bloqueio ??
              (!pre.cli_ok
                ? "CLI do agente não está pronto nesta máquina."
                : `MCPs faltando: ${pre.mcps_faltando.join(", ")}`)}
          </span>
        </div>
      )}

      {pre && pre.avisos_cross_os.length > 0 && (
        <div className="cv-bastao-alerta aviso" title={pre.avisos_cross_os.join("\n")}>
          <AlertTriangle size={12} />
          <span>{pre.avisos_cross_os.join(" · ")}</span>
        </div>
      )}
    </div>
  );
}
