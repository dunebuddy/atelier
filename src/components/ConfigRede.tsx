import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  Cloud,
  CloudDownload,
  CloudUpload,
  Copy,
  Eye,
  EyeOff,
  FolderGit2,
  KeyRound,
  Laptop,
  Link2,
  LogOut,
  Monitor,
  Network,
  Package,
  Pause,
  Play,
  QrCode,
  Radio,
  RefreshCw,
  ShieldAlert,
  ShieldBan,
  ShieldCheck,
  Smartphone,
  Server,
  UserPlus,
  X,
} from "lucide-react";
import {
  api,
  type Workspace,
  type WorkspaceRedeUi,
  type ConflitoWorkspaceUi,
  type DispositivoRedeUi,
  type EscolhaConflitoWorkspace,
  type EstadoDispositivo,
  type EstadoRedeUi,
  type EventoRedeTela,
  type InterfaceRedeUi,
  type PapelDispositivo,
  type PendenteAprovacaoUi,
  type ResultadoCriarRede,
  type ResultadoIniciarPareamento,
  type ResultadoRevogarDispositivo,
  type SasClientePendenteUi,
} from "../api";
import { confirmar } from "../dialogo";
import {
  assinarEstadoRede,
  obterEstadoRede,
  obterSnapshotEstadoRede,
  publicarEstadoRede,
} from "../redeEstadoCompartilhado";
import { abrir, avisar, falhou } from "../ui";
import { Interruptor } from "./Automacao";
import { ConfigTelaRemota } from "./ConfigTelaRemota";
import "../redeEstilos.css";

function dataUriSvgSeguro(svg: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

function formatarContagem(expiraEmUnix: number, agoraUnix: number): string {
  const rest = Math.max(0, expiraEmUnix - agoraUnix);
  const min = Math.floor(rest / 60);
  const seg = rest % 60;
  return `${min}:${String(seg).padStart(2, "0")}`;
}

function formatarDataUnix(unixSegs: number | null): string {
  if (!unixSegs) return "sem atestado";
  return new Date(unixSegs * 1000).toLocaleDateString("pt-BR");
}

function formatarHoraUnix(unixSegs: number): string {
  if (!unixSegs) return "";
  return new Date(unixSegs * 1000).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
}

/**
 * Códigos em que o atalho contextual "Sair e parear de novo" na linha de um par individual
 * é seguro: restrito a `dono_divergente` (erros como `dispositivo_revogado`, `recusado_pelo_par`
 * ou `autenticacao_recusada` podem ser problema do outro PC, não deste aparelho).
 */
const CODIGOS_SAIR_E_PAREAR = new Set(["dono_divergente"]);

function validarPorta(valor: string): number | null {
  const limpo = valor.trim();
  if (!/^\d+$/.test(limpo)) return null;
  const n = Number(limpo);
  return Number.isInteger(n) && n >= 1024 && n <= 65535 ? n : null;
}

function infoBadgeRota(rota: string | null | undefined): { rotulo: string; cor: string } {
  if (!rota) return { rotulo: "privada", cor: "cor-gray" };
  const r = rota.toLowerCase();
  if (r === "tailscale") return { rotulo: "Tailscale", cor: "cor-purple" };
  if (r === "lan") return { rotulo: "LAN", cor: "cor-blue" };
  if (r === "cgnat") return { rotulo: "CGNAT", cor: "cor-yellow" };
  return { rotulo: rota, cor: "cor-gray" };
}

function rotuloRota(rota: string | null | undefined): string {
  return infoBadgeRota(rota).rotulo;
}

function rotuloPapel(papel: PapelDispositivo): string {
  switch (papel) {
    case "par":
      return "Par completo";
    case "librarian":
      return "Librarian";
    case "companion":
      return "Companion";
  }
}

function infoStatusDispositivo(status: EstadoDispositivo): { rotulo: string; cor: string } {
  switch (status) {
    case "ativo":
      return { rotulo: "ativo", cor: "green" };
    case "revogado":
      return { rotulo: "revogado", cor: "red" };
    case "aposentado":
      return { rotulo: "aposentado", cor: "gray" };
    case "suspenso":
      return { rotulo: "suspenso", cor: "orange" };
  }
}

function rotuloOs(os: string): string {
  if (!os) return "";
  if (os === "linux") return "Linux";
  if (os === "windows") return "Windows";
  if (os === "android") return "Android";
  if (os === "macos") return "macOS";
  return os;
}

function rotuloPendencias(n: number): string {
  return `${n} ${n === 1 ? "pendência" : "pendências"}`;
}

function IconeDispositivo({ papel }: { papel: PapelDispositivo }) {
  if (papel === "companion") return <Smartphone size={15} />;
  if (papel === "librarian") return <Server size={15} />;
  return <Laptop size={15} />;
}

interface InterfaceItemExibicao {
  nome: string;
  ip: string;
  rota: string;
  padrao_selecionada: boolean;
}

const OPCOES_PAPEL_PAREAMENTO: { id: PapelDispositivo; nome: string; descricao: string }[] = [
  {
    id: "par",
    nome: "Par completo",
    descricao: "Sincroniza workspaces e cofre, pode administrar dispositivos",
  },
  {
    id: "companion",
    nome: "Companion",
    descricao: "Acesso restrito aos workspaces selecionados, sem cofre",
  },
  {
    id: "librarian",
    nome: "Librarian",
    descricao: "Nó de apoio e testemunha de vigência",
  },
];

const TOOLTIP_INVISIVEL =
  "Para o Warp, é como se esta máquina não tivesse este workspace — outros PCs continuam sincronizando entre si normalmente.";

function notificarWorkspacesMudaram() {
  window.dispatchEvent(new Event("atelier:workspaces"));
  window.dispatchEvent(new Event("atelier:dados"));
}

export function SecaoRede({
  recuperacaoPendente,
  setRecuperacaoPendente,
  aoIrWorkspaces,
}: {
  recuperacaoPendente?: ResultadoCriarRede | null;
  setRecuperacaoPendente?: (r: ResultadoCriarRede | null) => void;
  aoIrWorkspaces?: () => void;
}) {
  const snapInicial = obterSnapshotEstadoRede();
  const [carregando, setCarregando] = useState(!snapInicial.carregado);
  const [indisponivel, setIndisponivel] = useState(snapInicial.carregado && snapInicial.estado === null);
  const [erroCarregar, setErroCarregar] = useState<string | null>(null);
  const [estado, setEstado] = useState<EstadoRedeUi | null>(snapInicial.estado);
  const [interfaces, setInterfaces] = useState<InterfaceRedeUi[]>([]);
  const [workspacesLocais, setWorkspacesLocais] = useState<Workspace[]>([]);

  // Chave de Recuperação (elevada em App.tsx em RAM; fallback local apenas se usado isoladamente)
  const [chaveLocal, setChaveLocal] = useState<ResultadoCriarRede | null>(null);
  const chaveRecuperacao = setRecuperacaoPendente ? (recuperacaoPendente ?? null) : chaveLocal;
  const setChaveRecuperacao = setRecuperacaoPendente ?? setChaveLocal;
  const [guardouChave, setGuardouChave] = useState(false);
  const [copiouChave, setCopiouChave] = useState(false);

  // Fluxo inicial (estado === "desligada")
  const [modoInicial, setModoInicial] = useState<"criar" | "entrar">("criar");
  const [nick, setNick] = useState("");
  const [portaCriar, setPortaCriar] = useState("7478");
  const [ifacesCriar, setIfacesCriar] = useState<string[]>([]);
  const [ifacesCriarTocadas, setIfacesCriarTocadas] = useState(false);
  const [workspacesIniciaisCriar, setWorkspacesIniciaisCriar] = useState<string[]>([]);
  const [criando, setCriando] = useState(false);
  const [ocupadoWorkspaceId, setOcupadoWorkspaceId] = useState<string | null>(null);

  // Fluxo Entrar no Warp
  const [modoEntrar, setModoEntrar] = useState<"qr" | "pake">("qr");
  const [qrPayload, setQrPayload] = useState("");
  const [enderecoPake, setEnderecoPake] = useState("");
  const [codigoCurto, setCodigoCurto] = useState("");
  const [nomeDispositivo, setNomeDispositivo] = useState("");
  const [portaEntrar, setPortaEntrar] = useState("7478");
  const [ifacesEntrar, setIfacesEntrar] = useState<string[]>([]);
  const [ifacesEntrarTocadas, setIfacesEntrarTocadas] = useState(false);
  const [entrando, setEntrando] = useState(false);

  // Abertura de pareamento (escolha explícita de papel + segredos só da sessão local de abertura)
  const [configurandoPareamento, setConfigurandoPareamento] = useState(false);
  const [papelPareamento, setPapelPareamento] = useState<PapelDispositivo>("par");
  const [workspacesAutorizadas, setWorkspacesAutorizadas] = useState<string[]>([]);
  // Editor inline dos workspaces de um Companion já pareado (um card aberto por vez).
  const [editandoWorkspacesId, setEditandoWorkspacesId] = useState<string | null>(null);
  const [workspacesEdicao, setWorkspacesEdicao] = useState<string[]>([]);
  const [salvandoWorkspacesId, setSalvandoWorkspacesId] = useState<string | null>(null);
  const [salvandoLeituraId, setSalvandoLeituraId] = useState<string | null>(null);
  const [pareamentoSessao, setPareamentoSessao] = useState<ResultadoIniciarPareamento | null>(null);
  const [aprovacaoLocal, setAprovacaoLocal] = useState<PendenteAprovacaoUi | null>(null);
  const [sasClienteLocal, setSasClienteLocal] = useState<SasClientePendenteUi | null>(null);
  const [erroPareamento, setErroPareamento] = useState<string | null>(null);
  const [ocupadoPareamento, setOcupadoPareamento] = useState(false);
  const [confirmandoSas, setConfirmandoSas] = useState(false);
  const [agoraUnix, setAgoraUnix] = useState(() => Math.floor(Date.now() / 1000));

  // Transporte (quando ativa / pausada)
  const [portaCfg, setPortaCfg] = useState(() => String(snapInicial.estado?.porta || 7478));
  const [ifacesCfg, setIfacesCfg] = useState<string[]>(() => snapInicial.estado?.interfaces ?? []);
  const [salvandoTransporte, setSalvandoTransporte] = useState(false);
  const [alternandoEstado, setAlternandoEstado] = useState(false);
  const [salvandoToggle, setSalvandoToggle] = useState<string | null>(null);

  // Conflitos de workspace, revogação, reautorização (> 180d) e arbitragem de fork
  const [resolvendoConflito, setResolvendoConflito] = useState<string | null>(null);
  const [revogandoId, setRevogandoId] = useState<string | null>(null);
  const [saindo, setSaindo] = useState(false);
  const [posRevogacao, setPosRevogacao] = useState<{ nome: string; resultado: ResultadoRevogarDispositivo } | null>(null);
  const [sementeReaut, setSementeReaut] = useState("");
  const [reautorizando, setReautorizando] = useState(false);
  const [mostrarArbitragem, setMostrarArbitragem] = useState(false);
  const [sementeArbitrar, setSementeArbitrar] = useState("");
  const [revogarArbitrarPubHex, setRevogarArbitrarPubHex] = useState("");
  const [justificativaArbitrar, setJustificativaArbitrar] = useState("");
  const [arbitrando, setArbitrando] = useState(false);

  const aplicarEstado = useCallback((est: EstadoRedeUi | null) => {
    if (est === null) {
      setIndisponivel(true);
      setErroCarregar(null);
      setEstado(null);
    } else {
      setIndisponivel(false);
      setErroCarregar(null);
      setEstado(est);
      setPortaCfg(String(est.porta || 7478));
      setIfacesCfg(est.interfaces);
      if (!est.pareamento.ativa) {
        setPareamentoSessao(null);
        setAprovacaoLocal(null);
      }
      if (!est.pareamento.sas_cliente_pendente) {
        setSasClienteLocal(null);
      }
    }
  }, []);

  const carregarInterfaces = useCallback(async () => {
    try {
      const ifaces = await api.redeInterfaces();
      if (ifaces !== null) {
        setInterfaces(ifaces);
      }
    } catch {
      // Silencioso em recargas pontuais de interfaces
    }
  }, []);

  const carregar = useCallback(
    async (
      silencioso = false,
      opcoes?: { forcar?: boolean; recarregarInterfaces?: boolean },
    ) => {
      const forcar = opcoes?.forcar ?? !silencioso;
      const recarregarInterfaces = opcoes?.recarregarInterfaces ?? false;
      if (!silencioso) {
        setCarregando(true);
        setErroCarregar(null);
      }
      try {
        const [est, ifaces] = await Promise.all([
          obterEstadoRede({ forcar }),
          recarregarInterfaces ? api.redeInterfaces() : Promise.resolve(null),
        ]);
        aplicarEstado(est);
        if (ifaces !== null) {
          setInterfaces(ifaces);
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setIndisponivel(false);
        setErroCarregar(msg);
        if (silencioso) falhou(e);
      } finally {
        if (!silencioso) setCarregando(false);
      }
    },
    [aplicarEstado],
  );

  useEffect(() => {
    const desassinar = assinarEstadoRede((est) => {
      aplicarEstado(est);
      setCarregando(false);
    });
    carregar(false, { forcar: false, recarregarInterfaces: true });
    api
      .workspaces()
      .then((b) => setWorkspacesLocais(b.workspaces))
      .catch(() => {});
    return desassinar;
  }, [aplicarEstado, carregar]);

  // Pré-seleciona apenas interfaces marcadas com `padrao_selecionada` (nunca CGNAT nem bridges docker/virbr)
  useEffect(() => {
    if (interfaces.length === 0) return;
    const padroes = interfaces.filter((i) => i.padrao_selecionada).map((i) => i.ip);
    if (!ifacesCriarTocadas && ifacesCriar.length === 0 && padroes.length > 0) {
      setIfacesCriar(padroes);
    }
    if (!ifacesEntrarTocadas && ifacesEntrar.length === 0 && padroes.length > 0) {
      setIfacesEntrar(padroes);
    }
  }, [interfaces, ifacesCriarTocadas, ifacesCriar.length, ifacesEntrarTocadas, ifacesEntrar.length]);

  // Assina eventos reativos WebSocket { acao: "rede", ... } vindos do núcleo
  useEffect(() => {
    const aoEvento = (e: Event) => {
      const ev = (e as CustomEvent<EventoRedeTela>).detail;
      if (!ev || ev.acao !== "rede") return;
      if (ev.evento === "arquivo_progresso") return;

      if (ev.evento === "pareamento_sas" && ev.sessao_id) {
        setErroPareamento(null);
        if (ev.lado === "cliente" && ev.sas) {
          setSasClienteLocal({
            sessao_id: ev.sessao_id,
            sas: ev.sas,
            papel: ev.papel ?? "par",
          });
        } else if (ev.lado === "servidor") {
          setAprovacaoLocal({
            sessao_id: ev.sessao_id,
            metodo: ev.metodo ?? (ev.sas ? "pake" : "qr"),
            sas: ev.sas ?? null,
            candidato_nome: ev.candidato_nome ?? "Novo aparelho",
            candidato_os: ev.candidato_os ?? "",
            papel: ev.papel ?? "par",
            origem_ip: ev.origem_ip ?? null,
          });
        }
      } else if (ev.evento === "pareamento_concluido") {
        setAprovacaoLocal(null);
        setSasClienteLocal(null);
        setPareamentoSessao(null);
        setErroPareamento(null);
        if (ev.lado === "servidor") {
          avisar(`Aparelho pareado com sucesso: ${ev.nome ?? ev.device_id ?? "novo dispositivo"}.`);
        } else {
          const handle = ev.nick ? `@${ev.nick}${ev.tag ? `#${ev.tag}` : ""}` : "Warp";
          avisar(`Conectado ao Warp (${handle}).`);
        }
      } else if (ev.evento === "pareamento_erro") {
        setAprovacaoLocal(null);
        setSasClienteLocal(null);
        if (ev.erro) setErroPareamento(ev.erro);
      } else if (ev.evento === "pareamento_fechado") {
        setAprovacaoLocal(null);
        setPareamentoSessao(null);
      } else if (ev.evento === "config_mudou") {
        void carregarInterfaces();
      }
    };
    window.addEventListener("atelier:rede", aoEvento);
    return () => window.removeEventListener("atelier:rede", aoEvento);
  }, [carregarInterfaces]);

  // Contagem regressiva ao vivo do TTL de pareamento
  const expiraPareamento = estado?.pareamento.expira_em ?? pareamentoSessao?.expira_em ?? null;
  useEffect(() => {
    if (!expiraPareamento) return;
    setAgoraUnix(Math.floor(Date.now() / 1000));
    const t = window.setInterval(() => {
      const agora = Math.floor(Date.now() / 1000);
      setAgoraUnix(agora);
      if (agora > expiraPareamento) {
        carregar(true, { forcar: true });
      }
    }, 1000);
    return () => window.clearInterval(t);
  }, [expiraPareamento, carregar]);

  const copiarTexto = async (texto: string, mensagem: string) => {
    try {
      await navigator.clipboard.writeText(texto);
      avisar(mensagem);
      return true;
    } catch (e) {
      falhou(e);
      return false;
    }
  };

  const dispositivoLocal = useMemo(() => {
    if (!estado?.device_id) return null;
    return estado.dispositivos.find((d) => d.device_id === estado.device_id) ?? null;
  }, [estado]);

  const localEhAdmin = useMemo(() => {
    if (!dispositivoLocal) return false;
    return dispositivoLocal.status === "ativo" && dispositivoLocal.capacidades.includes("admin");
  }, [dispositivoLocal]);

  const localVigenciaVencida = Boolean(
    estado &&
      estado.estado !== "desligada" &&
      dispositivoLocal &&
      dispositivoLocal.status === "ativo" &&
      dispositivoLocal.vigencia_valida === false,
  );
  const diasVigenciaLocal = dispositivoLocal?.papel === "companion" ? 90 : 180;

  const temConflitoOuSuspensao = useMemo(() => {
    if (!estado?.sinal_atencao) return false;
    if (estado.dispositivos.some((d) => d.status === "suspenso")) return true;
    const m = (estado.motivo_atencao ?? "").toLowerCase();
    return m.includes("fork") || m.includes("suspens") || m.includes("conflito");
  }, [estado]);

  const fecharArbitragem = useCallback(() => {
    setMostrarArbitragem(false);
    setSementeArbitrar("");
    setRevogarArbitrarPubHex("");
    setJustificativaArbitrar("");
  }, []);

  useEffect(() => {
    if (!temConflitoOuSuspensao && mostrarArbitragem) {
      fecharArbitragem();
    }
  }, [temConflitoOuSuspensao, mostrarArbitragem, fecharArbitragem]);

  useEffect(() => {
    if (!localVigenciaVencida) {
      setSementeReaut("");
    }
  }, [localVigenciaVencida]);

  useEffect(() => {
    return () => {
      setSementeArbitrar("");
      setSementeReaut("");
    };
  }, []);

  const candidatosArbitragem = useMemo(() => {
    if (!estado) return [];
    return estado.dispositivos.filter(
      (d) => d.device_id !== estado.device_id && (d.status === "suspenso" || d.status === "ativo"),
    );
  }, [estado]);

  const dispositivosOrdenados = useMemo(() => {
    if (!estado) return [];
    return [...estado.dispositivos].sort((a, b) => {
      const aLocal = a.device_id === estado.device_id ? 0 : 1;
      const bLocal = b.device_id === estado.device_id ? 0 : 1;
      if (aLocal !== bLocal) return aLocal - bLocal;
      const aAtivo = a.status === "ativo" ? 0 : 1;
      const bAtivo = b.status === "ativo" ? 0 : 1;
      if (aAtivo !== bAtivo) return aAtivo - bAtivo;
      if (a.online !== b.online) return a.online ? -1 : 1;
      return a.nome.localeCompare(b.nome, "pt-BR");
    });
  }, [estado]);

  // Workspaces que podem ser liberados a um celular: só os da Rede Pessoal, com o `bancada_id` (UUID)
  // canônico. As ainda locais (`local:<caminho>`) não têm chave na rede e não entram aqui.
  const workspacesParaCompanion = useMemo(() => {
    if (!estado) return [];
    return estado.bancadas_rede
      .filter((b) => b.na_rede && !b.bancada_id.startsWith("local:"))
      .map((b) => ({ id: b.bancada_id, nome: b.nome }));
  }, [estado]);

  const rotuloWorkspaceCompanion = useCallback(
    (id: string) => {
      const achada = workspacesParaCompanion.find((b) => b.id === id);
      if (!achada) return `workspace desconhecido (${id.slice(0, 8)})`;
      const homonimas = workspacesParaCompanion.filter((b) => b.nome === achada.nome).length > 1;
      return homonimas ? `${achada.nome} (${id.slice(0, 8)})` : achada.nome;
    },
    [workspacesParaCompanion],
  );

  const transporteMudou = useMemo(() => {
    if (!estado) return false;
    const portaNum = Number(portaCfg);
    if (portaNum !== estado.porta) return true;
    const a = [...ifacesCfg].sort().join(",");
    const b = [...estado.interfaces].sort().join(",");
    return a !== b;
  }, [estado, portaCfg, ifacesCfg]);

  // Todas as interfaces exibidas no transporte: as detectadas + quaisquer IPs já salvos fora da detecção atual
  const interfacesParaTransporte = useMemo<InterfaceItemExibicao[]>(() => {
    const mapa = new Map<string, InterfaceItemExibicao>();
    for (const i of interfaces) mapa.set(i.ip, i);
    for (const ip of ifacesCfg) {
      if (!mapa.has(ip)) {
        mapa.set(ip, { nome: "configurada (offline)", ip, rota: "privada", padrao_selecionada: false });
      }
    }
    return [...mapa.values()];
  }, [interfaces, ifacesCfg]);

  const alternarLista = (item: string, lista: string[], setLista: (v: string[]) => void) => {
    if (lista.includes(item)) setLista(lista.filter((x) => x !== item));
    else setLista([...lista, item]);
  };

  // --- Ações ---

  const criarRede = async (e: React.FormEvent) => {
    e.preventDefault();
    const nickLimpo = nick.trim().replace(/^@+/, "");
    if (!nickLimpo) {
      falhou(new Error("Informe um apelido (@nick) para o seu Warp."));
      return;
    }
    const porta = validarPorta(portaCriar);
    if (porta === null) {
      falhou(new Error("Informe uma porta TCP válida entre 1024 e 65535."));
      return;
    }
    setCriando(true);
    try {
      const res = await api.redeCriar({
        nick: nickLimpo,
        porta,
        interfaces: ifacesCriar,
        bancadas_iniciais: workspacesIniciaisCriar,
      });
      setChaveRecuperacao(res);
      setGuardouChave(false);
      setCopiouChave(false);
      setNick("");
      setWorkspacesIniciaisCriar([]);
      avisar(`Warp @${res.nick}#${res.tag} criado.`);
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setCriando(false);
    }
  };

  const entrarNaRede = async (e: React.FormEvent) => {
    e.preventDefault();
    setErroPareamento(null);
    const porta = validarPorta(portaEntrar);
    if (porta === null) {
      falhou(new Error("Informe uma porta TCP válida entre 1024 e 65535."));
      return;
    }
    setEntrando(true);
    try {
      const nome = nomeDispositivo.trim() || undefined;
      const res =
        modoEntrar === "qr"
          ? await api.redeEntrar({
              qr_payload: qrPayload.trim(),
              nome_dispositivo: nome,
              interfaces: ifacesEntrar,
              porta,
              modo_seletivo: true,
            })
          : await api.redeEntrar({
              endereco: enderecoPake.trim(),
              codigo_curto: codigoCurto.trim(),
              nome_dispositivo: nome,
              interfaces: ifacesEntrar,
              porta,
              modo_seletivo: true,
            });

      if (res.status === "aguardando_sas") {
        setSasClienteLocal({
          sessao_id: res.sessao_id,
          sas: res.sas,
          papel: res.papel,
        });
      } else {
        setQrPayload("");
        setCodigoCurto("");
        avisar(`Conectado ao Warp @${res.nick}#${res.tag}.`);
      }
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setEntrando(false);
    }
  };

  const alternarPausa = async () => {
    if (!estado) return;
    setAlternandoEstado(true);
    try {
      if (estado.estado === "ativa") {
        await api.redePausar();
        setPareamentoSessao(null);
        setAprovacaoLocal(null);
        setConfigurandoPareamento(false);
        avisar("Warp pausado (Modo offline).");
      } else {
        await api.redeRetomar();
        avisar("Warp retomado.");
      }
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setAlternandoEstado(false);
    }
  };

  const iniciarMotorAgora = async () => {
    setAlternandoEstado(true);
    try {
      await api.redeRetomar();
      avisar("Warp iniciado.");
    } catch (err) {
      falhou(err);
    } finally {
      await carregar(true, { forcar: true });
      setAlternandoEstado(false);
    }
  };

  const iniciarPareamento = async () => {
    setErroPareamento(null);
    setOcupadoPareamento(true);
    try {
      const dados = await api.redePareamentoIniciar({
        papel_autorizado: papelPareamento,
        bancadas_autorizadas: papelPareamento === "companion" ? workspacesAutorizadas : [],
      });
      setPareamentoSessao(dados);
      setConfigurandoPareamento(false);
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setOcupadoPareamento(false);
    }
  };

  const cancelarPareamento = async () => {
    setOcupadoPareamento(true);
    try {
      await api.redePareamentoCancelar();
      setPareamentoSessao(null);
      setAprovacaoLocal(null);
      setErroPareamento(null);
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setOcupadoPareamento(false);
    }
  };

  const responderAprovacao = async (sessaoId: string, aceito: boolean, metodo: string) => {
    setConfirmandoSas(true);
    try {
      await api.redePareamentoConfirmarSas(sessaoId, aceito);
      setAprovacaoLocal(null);
      setSasClienteLocal(null);
      if (aceito) {
        avisar(
          metodo === "qr"
            ? "Pedido via QR Code autorizado. Concluindo pareamento…"
            : metodo === "ingresso_direto"
              ? "Ingresso direto aceito. Concluindo a conexão…"
              : "Código de segurança confirmado. Concluindo pareamento…",
        );
      } else {
        avisar("Pareamento recusado.");
      }
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setConfirmandoSas(false);
    }
  };

  const salvarTransporte = async () => {
    const porta = validarPorta(portaCfg);
    if (porta === null) {
      falhou(new Error("Informe uma porta TCP válida entre 1024 e 65535."));
      return;
    }
    setSalvandoTransporte(true);
    try {
      await api.redeAtualizarConfig({
        porta,
        interfaces: ifacesCfg,
      });
      // Limpa qualquer QR/código curto local imediatamente para não exibir endereços/porta antigos
      setPareamentoSessao(null);
      setAprovacaoLocal(null);
      avisar("Configurações de transporte atualizadas.");
      await carregar(true, { forcar: true, recarregarInterfaces: true });
    } catch (err) {
      falhou(err);
    } finally {
      setSalvandoTransporte(false);
    }
  };

  const mudarDescobertaLan = async (ligado: boolean) => {
    setSalvandoToggle("descoberta");
    try {
      await api.redeAtualizarConfig({ descoberta_lan: ligado });
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setSalvandoToggle(null);
    }
  };

  const mudarControleRemoto = async (bloqueado: boolean) => {
    setSalvandoToggle("remoto");
    try {
      await api.redeAtualizarConfig({ controle_remoto_bloqueado: bloqueado });
      avisar(bloqueado ? "Controle remoto bloqueado neste computador." : "Controle remoto liberado neste computador.");
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setSalvandoToggle(null);
    }
  };

  const resolverConflito = async (c: ConflitoWorkspaceUi, escolha: EscolhaConflitoWorkspace) => {
    if (escolha === "arquivar_local") {
      const avisoCofre = c.tem_cofre
        ? "\n\nATENÇÃO: este workspace local possui um cofre (cofre.db) vinculado ao caminho local. É recomendável fechá-lo e verificar seus segredos antes de arquivar."
        : "";
      const ok = await confirmar(
        `Arquivar o workspace local “${c.nome_local}” (${c.caminho_local}) e usar o workspace “${c.nome_rede}” da rede no lugar dele?${avisoCofre}`,
        {
          titulo: "Arquivar workspace local",
          confirmar: "Arquivar e usar o da rede",
          cancelar: "Cancelar",
          perigo: true,
        },
      );
      if (!ok) return;
    }

    setResolvendoConflito(c.bancada_id);
    try {
      const res = await api.redeResolverConflitoWorkspace({
        bancada_id: c.bancada_id,
        nome_rede: c.nome_rede,
        escolha,
      });
      if (escolha === "pasta_separada") {
        avisar(`Workspace da rede criado como “${res.nome_bancada}” em pasta separada.`);
      } else {
        avisar(
          res.caminho_arquivado
            ? `Workspace local arquivado em ${res.caminho_arquivado}. O workspace “${res.nome_bancada}” agora usa o da rede.`
            : `Workspace “${res.nome_bancada}” vinculado à rede.`,
        );
      }
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setResolvendoConflito(null);
    }
  };

  const reautorizarAparelho = async (e: React.FormEvent) => {
    e.preventDefault();
    const codigo = sementeReaut.trim();
    if (!codigo) return;
    setSementeReaut("");
    setReautorizando(true);
    try {
      const res = await api.redeReautorizarComSemente(codigo);
      avisar(`Aparelho reautorizado com sucesso (vigência válida até ${formatarDataUnix(res.expira_em)}).`);
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setReautorizando(false);
    }
  };

  const arbitrarFork = async (e: React.FormEvent) => {
    e.preventDefault();
    const codigo = sementeArbitrar.trim();
    const just = justificativaArbitrar.trim() || "Arbitragem de conflito com Chave de Recuperação";
    if (!codigo) return;
    setSementeArbitrar("");
    setArbitrando(true);
    try {
      await api.redeArbitrarFork({
        codigo_semente: codigo,
        dispositivo_revogado_pub_hex: revogarArbitrarPubHex || null,
        justificativa: just,
      });
      setMostrarArbitragem(false);
      setRevogarArbitrarPubHex("");
      setJustificativaArbitrar("");
      avisar("Conflito no log arbitrado com sucesso.");
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setArbitrando(false);
    }
  };

  const revogarDispositivo = async (d: DispositivoRedeUi) => {
    const ok = await confirmar(
      `Revogar o aparelho “${d.nome}” (${rotuloPapel(d.papel)}${d.os ? ` · ${rotuloOs(d.os)}` : ""})?\n\n` +
        "Esta ação derruba imediatamente as conexões dele, anula atestados de vigência, invalida em cascata aparelhos delegados só por ele e rotaciona todas as chaves operacionais da rede.",
      {
        titulo: "Revogar dispositivo do Warp",
        confirmar: "Revogar dispositivo",
        cancelar: "Cancelar",
        perigo: true,
      },
    );
    if (!ok) return;

    // A chave pública identifica sem ambiguidade: um aparelho re-pareado volta com o mesmo `device_id`.
    setRevogandoId(d.device_pub_hex);
    try {
      const res = await api.redeRevogarDispositivo(d.device_pub_hex, "revogado pela interface");
      setPosRevogacao({ nome: d.nome, resultado: res });
      avisar(`Dispositivo “${d.nome}” revogado e chaves da rede rotacionadas.`);
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setRevogandoId(null);
    }
  };

  /**
   * Sair do Warp neste aparelho (e parear de novo). Nada do usuário é apagado: o núcleo arquiva uma cópia do
   * catálogo da rede e limpa só a identidade de rede. Quem é o único admin confirma em dois passos.
   */
  const sairDoWarp = async () => {
    if (!estado || saindo) return;
    const outrosAtivos = estado.dispositivos.filter(
      (x) => x.device_id !== estado.device_id && x.status === "ativo",
    );
    const unicoAdmin = localEhAdmin && !outrosAtivos.some((x) => x.capacidades.includes("admin"));
    const ok = await confirmar(
      "Sair do Warp neste aparelho?\n\n" +
        "Seus documentos, conversas, notas e workspaces locais NÃO são apagados.\n\n" +
        "O atelier guarda uma cópia automática do catálogo da rede e limpa só a identidade de rede deste PC " +
        "(chaves e lista de aparelhos). Depois você pode parear de novo, direto na aba “Entrar”." +
        (outrosAtivos.length > 0
          ? "\n\nHá outros aparelhos neste Warp: revogue a entrada antiga deste PC no outro aparelho para ela não ficar duplicada."
          : ""),
      {
        titulo: "Sair do Warp",
        confirmar: unicoAdmin ? "Continuar…" : "Sair do Warp",
        cancelar: "Cancelar",
        perigo: true,
      },
    );
    if (!ok) return;
    if (unicoAdmin) {
      const certeza = await confirmar(
        "Este aparelho é o único administrador (raiz) deste Warp.\n\n" +
          "Se você sair, os outros aparelhos ficam sem administrador: ninguém mais poderá parear aparelhos novos nem " +
          "revogar entradas, e só a chave de recuperação devolve essa autoridade.\n\n" +
          "Só continue se você guardou a chave de recuperação.",
        {
          titulo: "Atenção: único administrador",
          confirmar: "Sim, sair mesmo assim",
          cancelar: "Voltar",
          perigo: true,
        },
      );
      if (!certeza) return;
    }
    setSaindo(true);
    try {
      const res = await api.redeSair();
      setPareamentoSessao(null);
      setAprovacaoLocal(null);
      setSasClienteLocal(null);
      setConfigurandoPareamento(false);
      setEditandoWorkspacesId(null);
      setPosRevogacao(null);
      setModoInicial("entrar");
      setModoEntrar("qr");
      await carregar(true, { forcar: true });
      avisar(
        res.backup
          ? "Você saiu do Warp. Seus dados não foram tocados e o catálogo ficou arquivado. Pronto para parear de novo."
          : "Você saiu do Warp. Pronto para parear de novo.",
      );
      for (const aviso of res.avisos) avisar(aviso);
    } catch (err) {
      falhou(err);
    } finally {
      setSaindo(false);
    }
  };

  const abrirEditorWorkspaces = (d: DispositivoRedeUi) => {
    if (editandoWorkspacesId === d.device_id) {
      setEditandoWorkspacesId(null);
      return;
    }
    setWorkspacesEdicao(d.bancadas_autorizadas ?? []);
    setEditandoWorkspacesId(d.device_id);
  };

  const salvarWorkspacesCompanion = async (d: DispositivoRedeUi) => {
    setSalvandoWorkspacesId(d.device_id);
    try {
      await api.atualizarWorkspacesCompanion(d.device_id, workspacesEdicao);
      avisar(`Workspaces do celular “${d.nome}” atualizados.`);
      setEditandoWorkspacesId(null);
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setSalvandoWorkspacesId(null);
    }
  };

  /** Liga/desliga o somente leitura do celular: marcado = escreve e aprova permissões (o padrão). */
  const alternarEscritaCompanion = async (d: DispositivoRedeUi, permitir: boolean) => {
    setSalvandoLeituraId(d.device_id);
    try {
      await api.definirCompanionSomenteLeitura(d.device_id, !permitir);
      avisar(
        permitir
          ? `O celular “${d.nome}” pode escrever e aprovar permissões.`
          : `O celular “${d.nome}” agora só lê (sem escrever nem aprovar permissões).`,
      );
      await carregar(true, { forcar: true });
    } catch (err) {
      falhou(err);
    } finally {
      setSalvandoLeituraId(null);
    }
  };

  const publicarWorkspaceResumo = async (b: WorkspaceRedeUi) => {
    if (!b.caminho_local) return;
    setOcupadoWorkspaceId(b.bancada_id);
    try {
      await api.redePublicarWorkspace(b.caminho_local);
      await carregar(true, { forcar: true });
      avisar(`Workspace “${b.nome}” publicado no Warp.`);
    } catch (err) {
      falhou(err);
    } finally {
      setOcupadoWorkspaceId(null);
    }
  };

  const alterarSyncResumo = async (b: WorkspaceRedeUi, sincronizar: boolean) => {
    setOcupadoWorkspaceId(b.bancada_id);
    try {
      const novo = await api.redeAlterarSincronizacaoWorkspace(b.bancada_id, sincronizar, false);
      publicarEstadoRede(novo);
      aplicarEstado(novo);
      notificarWorkspacesMudaram();
      avisar(
        sincronizar
          ? `Workspace “${b.nome}” sincronizando neste computador.`
          : `Sincronização de “${b.nome}” pausada neste PC (arquivos locais mantidos).`,
      );
    } catch (err) {
      falhou(err);
    } finally {
      setOcupadoWorkspaceId(null);
    }
  };

  const alterarVisibilidadeResumo = async (b: WorkspaceRedeUi, oculta: boolean) => {
    setOcupadoWorkspaceId(b.bancada_id);
    try {
      const novo = await api.redeOcultarWorkspace(b.bancada_id, oculta);
      publicarEstadoRede(novo);
      aplicarEstado(novo);
      avisar(
        oculta
          ? `Workspace “${b.nome}” marcado como invisível neste PC.`
          : `Workspace “${b.nome}” voltou a ficar visível neste PC.`,
      );
    } catch (err) {
      falhou(err);
    } finally {
      setOcupadoWorkspaceId(null);
    }
  };

  if (carregando && !estado) {
    return (
      <>
        <h3>Warp</h3>
        <p className="dica">Carregando Warp…</p>
      </>
    );
  }

  if (indisponivel) {
    return (
      <>
        <h3>Warp</h3>
        <div className="rede-alerta info">
          <Network size={16} />
          <div className="rede-alerta-corpo">
            <strong>Warp indisponível nesta compilação</strong>
            <p>
              O núcleo em execução não foi compilado com o módulo do Warp (<code>feature &quot;rede&quot;</code>).
              O atelier continua operando normalmente em modo local.
            </p>
          </div>
        </div>
      </>
    );
  }

  if (!estado) {
    return (
      <>
        <h3>Warp</h3>
        <div className="rede-alerta erro" role="alert">
          <AlertTriangle size={18} />
          <div className="rede-alerta-corpo">
            <strong>Não foi possível consultar o Warp</strong>
            <p>{erroCarregar ?? "Falha de comunicação com o núcleo local do atelier."}</p>
            <div className="rede-acoes">
              <button type="button" className="btn" onClick={() => carregar(false, { forcar: true, recarregarInterfaces: true })}>
                <RefreshCw size={14} /> Tentar novamente
              </button>
            </div>
          </div>
        </div>
      </>
    );
  }

  const parEstado = estado.pareamento;
  const janelaServidorAberta = estado.estado === "ativa" && parEstado.ativa;
  const aprovacaoPendente: PendenteAprovacaoUi | null = parEstado.pendente_aprovacao ?? aprovacaoLocal;
  const sasClienteAtivo: SasClientePendenteUi | null = parEstado.sas_cliente_pendente ?? sasClienteLocal;
  const papelAtivoPareamento = parEstado.papel_autorizado ?? pareamentoSessao?.papel_autorizado ?? null;
  const tentativasRestantes = parEstado.tentativas_restantes;
  const enderecosPareamento = pareamentoSessao?.enderecos ?? [];

  const portaCriarValida = validarPorta(portaCriar) !== null;
  const portaEntrarValida = validarPorta(portaEntrar) !== null;
  const portaCfgValida = validarPorta(portaCfg) !== null;

  const workspacesRede = estado.bancadas_rede ?? [];
  const workspacesLocaisCriar: { chave: string; nome: string; caminho: string | null }[] =
    workspacesRede.some((b) => b.presente_local)
      ? workspacesRede
          .filter((b) => b.presente_local)
          .map((b) => ({
            chave: b.caminho_local ?? b.bancada_id,
            nome: b.nome,
            caminho: b.caminho_local,
          }))
      : workspacesLocais.map((b) => ({
          chave: b.caminho,
          nome: b.nome,
          caminho: b.caminho,
        }));

  const qtdSincronizandoAqui = workspacesRede.filter((b) => b.na_rede && b.presente_local && b.sincronizando).length;
  const qtdDisponiveisOutros = workspacesRede.filter((b) => b.na_rede && !b.presente_local).length;
  const qtdLocaisFora = workspacesRede.filter((b) => !b.na_rede && b.presente_local).length;

  const workspacesLocaisResumo = workspacesRede.filter((b) => b.presente_local);
  const workspacesOutrosPcsResumo = workspacesRede.filter((b) => !b.presente_local);

  const renderLinhaWorkspaceResumo = (b: WorkspaceRedeUi) => {
    const ocupado = ocupadoWorkspaceId === b.bancada_id;
    return (
    <div key={b.bancada_id} className="rede-resumo-linha">
      <div className="rede-resumo-info">
        <div className="rede-resumo-topo">
          <strong>{b.nome}</strong>
          {renderBadgeWorkspaceResumo(b)}
        </div>
        {b.na_rede && (
          <span className="rede-sync-dispositivos">
            {b.em_dispositivos.length > 0
              ? `Em: ${b.em_dispositivos.join(", ")}`
              : "No Warp"}
          </span>
        )}
      </div>
      <div className="rede-sync-acoes">
        {b.oculta_local ? (
          <button
            type="button"
            className="btn rede-btn-compacto"
            disabled={ocupado}
            title="Volta a exibir este workspace para o Warp neste computador."
            onClick={() => alterarVisibilidadeResumo(b, false)}
          >
            <Eye size={13} /> Tornar visível
          </button>
        ) : !b.na_rede && b.presente_local && b.caminho_local ? (
          <>
            <button
              type="button"
              className="btn rede-btn-compacto"
              disabled={ocupado}
              onClick={() => publicarWorkspaceResumo(b)}
            >
              <CloudUpload size={13} /> Publicar no Warp
            </button>
            <button
              type="button"
              className="btn rede-btn-discreto"
              disabled={ocupado}
              title={TOOLTIP_INVISIVEL}
              onClick={() => alterarVisibilidadeResumo(b, true)}
            >
              <EyeOff size={13} /> Tornar invisível
            </button>
          </>
        ) : b.na_rede && !b.presente_local ? (
          <>
            <button
              type="button"
              className="btn primario rede-btn-compacto"
              disabled={ocupado}
              onClick={() => alterarSyncResumo(b, true)}
            >
              <CloudDownload size={13} /> Sincronizar neste PC
            </button>
            <button
              type="button"
              className="btn rede-btn-discreto"
              disabled={ocupado}
              title={TOOLTIP_INVISIVEL}
              onClick={() => alterarVisibilidadeResumo(b, true)}
            >
              <EyeOff size={13} /> Tornar invisível
            </button>
          </>
        ) : b.na_rede && b.sincronizando ? (
          <>
            <button
              type="button"
              className="btn rede-btn-compacto"
              disabled={ocupado}
              title="Para de sincronizar neste computador mantendo os arquivos locais (nunca apaga nos outros PCs)."
              onClick={() => alterarSyncResumo(b, false)}
            >
              <Pause size={13} /> Parar sync
            </button>
            <button
              type="button"
              className="btn rede-btn-discreto"
              disabled={ocupado}
              title={TOOLTIP_INVISIVEL}
              onClick={() => alterarVisibilidadeResumo(b, true)}
            >
              <EyeOff size={13} /> Tornar invisível
            </button>
          </>
        ) : b.na_rede && !b.sincronizando ? (
          <>
            {!b.tem_conflito && (
              <button
                type="button"
                className="btn rede-btn-compacto"
                disabled={ocupado}
                onClick={() => alterarSyncResumo(b, true)}
              >
                <Cloud size={13} /> Sincronizar aqui
              </button>
            )}
            <button
              type="button"
              className="btn rede-btn-discreto"
              disabled={ocupado}
              title={TOOLTIP_INVISIVEL}
              onClick={() => alterarVisibilidadeResumo(b, true)}
            >
              <EyeOff size={13} /> Tornar invisível
            </button>
          </>
        ) : null}
      </div>
    </div>
    );
  };

  const renderBadgeWorkspaceResumo = (b: WorkspaceRedeUi) => {
    if (b.tem_conflito) return <span className="tag cor-yellow">Conflito pendente</span>;
    if (b.oculta_local) return <span className="tag cor-gray">Invisível neste PC</span>;
    if (b.na_rede && !b.presente_local) return <span className="tag cor-blue">Em outro PC</span>;
    if (b.na_rede && b.sincronizando) return <span className="tag cor-green">Sincronizando</span>;
    if (b.na_rede && !b.sincronizando) return <span className="tag cor-yellow">Pausada neste PC</span>;
    return <span className="tag cor-gray">Só neste PC</span>;
  };

  return (
    <>
      <h3>Warp</h3>
      <p className="dica">
        Sincronização P2P criptografada ponta a ponta entre seus computadores, exclusivamente em rede privada (LAN ou Tailscale).
        Sempre desligada por padrão até você ativar.
      </p>

      {/* Banner de erro ao atualizar em segundo plano */}
      {erroCarregar && (
        <div className="rede-alerta erro" role="alert">
          <AlertTriangle size={16} />
          <div className="rede-alerta-corpo">
            <strong>Falha ao atualizar o estado do Warp</strong>
            <p>{erroCarregar}</p>
            <div className="rede-acoes">
              <button type="button" className="btn" onClick={() => carregar(false, { forcar: true, recarregarInterfaces: true })}>
                <RefreshCw size={14} /> Tentar novamente
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Sinal de atenção de segurança (ex.: tentativa de acesso de dispositivo revogado ou conflito/suspensão no log) */}
      {estado.sinal_atencao && (
        <div className="rede-alerta erro" role="alert">
          <ShieldAlert size={18} />
          <div className="rede-alerta-corpo">
            <strong>Atenção no Warp</strong>
            <p>
              {estado.motivo_atencao ??
                "Foi detectada uma tentativa de acesso rejeitada ou condição de segurança que requer verificação."}
            </p>
            {temConflitoOuSuspensao && (
              <div className="rede-recuperacao-inline">
                <button
                  type="button"
                  className="btn"
                  aria-expanded={mostrarArbitragem}
                  onClick={() => {
                    if (mostrarArbitragem) fecharArbitragem();
                    else setMostrarArbitragem(true);
                  }}
                >
                  {mostrarArbitragem ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                  <KeyRound size={14} /> Resolver com Chave de Recuperação
                </button>
                {mostrarArbitragem && (
                  <form className="rede-inline-form" onSubmit={arbitrarFork}>
                    <label className="rede-campo">
                      <span>Chave de Recuperação (offline)</span>
                      <input
                        type="password"
                        className="campo mono"
                        autoComplete="off"
                        spellCheck={false}
                        placeholder="XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX"
                        value={sementeArbitrar}
                        disabled={arbitrando}
                        onChange={(e) => setSementeArbitrar(e.target.value)}
                      />
                    </label>
                    {candidatosArbitragem.length > 0 && (
                      <label className="rede-campo">
                        <span>Revogar dispositivo em conflito (opcional)</span>
                        <select
                          className="campo"
                          value={revogarArbitrarPubHex}
                          disabled={arbitrando}
                          onChange={(e) => setRevogarArbitrarPubHex(e.target.value)}
                        >
                          <option value="">Nenhum (apenas liberar suspensos)</option>
                          {candidatosArbitragem.map((d) => (
                            <option key={d.device_pub_hex} value={d.device_pub_hex}>
                              {d.nome} ({rotuloPapel(d.papel)} · {infoStatusDispositivo(d.status).rotulo})
                            </option>
                          ))}
                        </select>
                      </label>
                    )}
                    <label className="rede-campo">
                      <span>Justificativa</span>
                      <input
                        type="text"
                        className="campo"
                        placeholder="Ex.: Arbitragem de fork após uso offline prolongado"
                        value={justificativaArbitrar}
                        disabled={arbitrando}
                        onChange={(e) => setJustificativaArbitrar(e.target.value)}
                      />
                    </label>
                    <div className="rede-acoes">
                      <button
                        type="submit"
                        className="btn primario"
                        disabled={arbitrando || !sementeArbitrar.trim()}
                      >
                        <KeyRound size={14} /> {arbitrando ? "Arbitrando…" : "Arbitrar conflito"}
                      </button>
                      <button
                        type="button"
                        className="btn"
                        disabled={arbitrando}
                        onClick={fecharArbitragem}
                      >
                        Cancelar
                      </button>
                    </div>
                  </form>
                )}
              </div>
            )}
          </div>
        </div>
      )}

      {/* Alerta de vigência vencida (> 90d companion / > 180d demais papéis — cenário "12 meses no Alasca") */}
      {localVigenciaVencida && (
        <div className="rede-alerta aviso" role="alert">
          <KeyRound size={18} />
          <div className="rede-alerta-corpo">
            <strong>Vigência deste aparelho expirada</strong>
            <p>
              O atestado de vigência deste aparelho venceu (&gt; {diasVigenciaLocal} dias offline). Seus dados locais continuam
              intactos; digite sua Chave de Recuperação para reautorizar este aparelho agora.
            </p>
            <form className="rede-inline-form" onSubmit={reautorizarAparelho}>
              <label className="rede-campo">
                <span>Chave de Recuperação</span>
                <input
                  type="password"
                  className="campo mono"
                  autoComplete="off"
                  spellCheck={false}
                  placeholder="XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX"
                  value={sementeReaut}
                  disabled={reautorizando}
                  onChange={(e) => setSementeReaut(e.target.value)}
                />
              </label>
              <div className="rede-acoes">
                <button
                  type="submit"
                  className="btn primario"
                  disabled={reautorizando || !sementeReaut.trim()}
                >
                  <KeyRound size={14} /> {reautorizando ? "Reautorizando…" : "Reautorizar aparelho"}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* Cartão de Chave de Recuperação — exibição única obrigatória após criar a Warp */}
      {chaveRecuperacao && (
        <div className="rede-recuperacao" role="region" aria-label="Chave de Recuperação do Warp">
          <div className="rede-recuperacao-cab">
            <KeyRound size={18} />
            <strong>Guarde sua Chave de Recuperação agora (exibição única)</strong>
          </div>
          {chaveRecuperacao.aviso && (
            <div className="rede-alerta aviso" role="alert" style={{ marginBottom: 0 }}>
              <AlertTriangle size={16} />
              <div className="rede-alerta-corpo">
                <strong>Warp criado e chave gerada, mas a escuta de rede precisa de ajuste</strong>
                <p>{chaveRecuperacao.aviso}</p>
              </div>
            </div>
          )}
          <p className="dica" style={{ margin: 0 }}>
            Esta chave deriva a raiz offline do seu Warp (<code>@{chaveRecuperacao.nick}#{chaveRecuperacao.tag}</code>).
            Ela <strong>nunca é gravada em disco</strong> nem poderá ser exibida novamente depois que você fechar este cartão.
            Anote em papel ou guarde num cofre externo seguro.
          </p>
          <div className="rede-chave-caixa">
            <span className="rede-chave-codigo">{chaveRecuperacao.codigo_recuperacao}</span>
            <button
              type="button"
              className="btn"
              onClick={async () => {
                const ok = await copiarTexto(chaveRecuperacao.codigo_recuperacao, "Chave de Recuperação copiada.");
                if (ok) setCopiouChave(true);
              }}
            >
              {copiouChave ? <Check size={14} /> : <Copy size={14} />}
              {copiouChave ? "Copiada" : "Copiar chave"}
            </button>
          </div>
          <label className="rede-confirmar-guarda">
            <input
              type="checkbox"
              checked={guardouChave}
              onChange={(e) => setGuardouChave(e.target.checked)}
            />
            Guardei esta chave fora deste computador
          </label>
          <div className="rede-acoes">
            <button
              type="button"
              className="btn primario"
              disabled={!guardouChave}
              onClick={() => {
                setChaveRecuperacao(null);
                setGuardouChave(false);
                setCopiouChave(false);
              }}
            >
              <Check size={14} /> Concluir
            </button>
          </div>
        </div>
      )}

      {/* Alerta explícito de conflitos de workspaces pré-existentes (nunca merge cego) */}
      {estado.conflitos_bancada.length > 0 && (
        <div className="rede-alerta aviso" role="alert">
          <FolderGit2 size={18} />
          <div className="rede-alerta-corpo">
            <strong>Conflito de workspaces pré-existentes</strong>
            <p>
              Este computador já possui workspaces locais com o mesmo nome de workspaces da rede. O atelier nunca faz
              mesclagem automática — escolha o destino de cada workspace abaixo:
            </p>
            {estado.conflitos_bancada.map((c) => {
              const ocupado = resolvendoConflito === c.bancada_id;
              return (
                <div key={c.bancada_id} className="rede-conflito-item">
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    <strong>{c.nome_local}</strong>
                    <span className="tag cor-yellow">colide com “{c.nome_rede}” na rede</span>
                    {c.tem_cofre && <span className="tag cor-red">possui cofre.db</span>}
                  </div>
                  <div className="rede-conflito-caminho">{c.caminho_local}</div>
                  <div className="rede-acoes">
                    <button
                      type="button"
                      className="btn primario"
                      disabled={ocupado}
                      onClick={() => resolverConflito(c, "pasta_separada")}
                    >
                      Manter em pasta separada
                    </button>
                    <button
                      type="button"
                      className="btn"
                      disabled={ocupado}
                      onClick={() => resolverConflito(c, "arquivar_local")}
                    >
                      Arquivar workspace local e usar o da rede
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* Alerta pós-revogação listando os nomes dos segredos do cofre para rotação nos serviços de origem */}
      {posRevogacao && (
        <div className="rede-alerta aviso" role="alert">
          <ShieldAlert size={18} />
          <div className="rede-alerta-corpo">
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <strong>Aparelho “{posRevogacao.nome}” revogado — atenção aos segredos do cofre</strong>
              <button
                type="button"
                className="btn-icone mini"
                title="Fechar aviso"
                aria-label="Fechar aviso"
                onClick={() => setPosRevogacao(null)}
              >
                <X size={14} />
              </button>
            </div>
            <p>
              As chaves operacionais da rede foram rotacionadas e novas conexões deste aparelho serão rejeitadas.
              {posRevogacao.resultado.revogados_em_cascata.length > 0 &&
                ` Também foram invalidados em cascata ${posRevogacao.resultado.revogados_em_cascata.length} dispositivo(s) delegados exclusivamente por ele.`}
            </p>
            {posRevogacao.resultado.segredos_para_trocar.length > 0 ? (
              <>
                <p>
                  Como dados já baixados antes da revogação podem ter ficado em disco naquele aparelho, recomenda-se
                  trocar nos serviços de origem os seguintes segredos do cofre:
                </p>
                <ul className="rede-segredos-lista">
                  {posRevogacao.resultado.segredos_para_trocar.map((grupo) => (
                    <li key={grupo.bancada_id ?? grupo.bancada}>
                      <strong>{grupo.bancada}:</strong> {grupo.nomes.join(", ")}
                    </li>
                  ))}
                </ul>
              </>
            ) : (
              <p>Nenhum segredo local do cofre foi encontrado nos workspaces deste computador.</p>
            )}
          </div>
        </div>
      )}

      {/* Alerta de chaveiro nativo indisponível (sem fallback em arquivo) */}
      {!estado.chaveiro_ok && (
        <div className="rede-alerta erro" role="alert">
          <AlertTriangle size={18} />
          <div className="rede-alerta-corpo">
            <strong>Chaveiro nativo do sistema indisponível</strong>
            <p>
              {estado.chaveiro_erro ??
                "Não foi possível acessar o chaveiro nativo do sistema operacional (Secret Service no Linux / Gerenciador de Credenciais no Windows)."}
            </p>
            <p>
              Por segurança, o atelier <strong>nunca</strong> grava chaves de rede em arquivos soltos no disco. Desbloqueie
              ou habilite o chaveiro do sistema e tente novamente.
            </p>
            <div className="rede-acoes">
              <button type="button" className="btn" onClick={() => carregar(false, { forcar: true, recarregarInterfaces: true })}>
                <RefreshCw size={14} /> Verificar novamente
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Rede "ativa" na config, mas o motor (listeners/descoberta) ainda não subiu */}
      {estado.estado === "ativa" && estado.runtime_ativo === false && (
        <div className="rede-alerta erro" role="alert">
          <AlertTriangle size={18} />
          <div className="rede-alerta-corpo">
            <strong>Motor do Warp ainda não iniciou</strong>
            {estado.erro_runtime && <p>{estado.erro_runtime}</p>}
            <p>O atelier continua tentando iniciar automaticamente em segundo plano.</p>
            <div className="rede-acoes">
              <button type="button" className="btn" disabled={alternandoEstado} onClick={iniciarMotorAgora}>
                <RefreshCw size={14} /> Tentar iniciar agora
              </button>
            </div>
          </div>
        </div>
      )}

      {/* ==================== ESTADO DESLIGADA ==================== */}
      {estado.estado === "desligada" && (
        <>
          {/* Cartão SAS pendente no lado cliente (sobrevive à remontagem da tela) */}
          {sasClienteAtivo && (
            <div className="rede-sas-cartao" style={{ marginBottom: 14 }} role="alertdialog" aria-label="Conferência SAS">
              <strong>Confira o código de segurança (SAS) nas duas telas</strong>
              <div className="rede-meta">
                Papel autorizado pelo administrador:{" "}
                <span className="selo cor-blue">{rotuloPapel(sasClienteAtivo.papel)}</span>
              </div>
              <p className="dica" style={{ margin: 0, color: "var(--texto)" }}>
                Verifique se os 6 dígitos abaixo são <strong>exatamente iguais</strong> aos exibidos no outro computador
                antes de confirmar:
              </p>
              <div className="rede-sas-digitos">{sasClienteAtivo.sas}</div>
              <div className="rede-acoes">
                <button
                  type="button"
                  className="btn primario"
                  disabled={confirmandoSas}
                  onClick={() => responderAprovacao(sasClienteAtivo.sessao_id, true, "pake")}
                >
                  <Check size={14} /> Confirmar (batem)
                </button>
                <button
                  type="button"
                  className="btn perigo"
                  disabled={confirmandoSas}
                  onClick={() => responderAprovacao(sasClienteAtivo.sessao_id, false, "pake")}
                >
                  <X size={14} /> Recusar (não batem)
                </button>
              </div>
            </div>
          )}

          <div className="rede-abas" role="tablist" aria-label="Ativar Warp">
            <button
              type="button"
              role="tab"
              aria-selected={modoInicial === "criar"}
              className={`rede-aba${modoInicial === "criar" ? " ativa" : ""}`}
              onClick={() => setModoInicial("criar")}
            >
              <ShieldCheck size={14} /> Criar Warp
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={modoInicial === "entrar"}
              className={`rede-aba${modoInicial === "entrar" ? " ativa" : ""}`}
              onClick={() => setModoInicial("entrar")}
            >
              <UserPlus size={14} /> Entrar no Warp
            </button>
          </div>

          {modoInicial === "criar" ? (
            <div className="auto-bloco">
              <div className="auto-cabeca">
                <ShieldCheck size={16} />
                <strong>Criar Warp</strong>
              </div>
              <p className="dica">
                Cria sua identidade criptográfica neste computador e exibe a Chave de Recuperação uma única vez.
                A escuta ocorre somente nas interfaces privadas selecionadas — nunca em <code>0.0.0.0</code>.
              </p>

              <form className="rede-form" onSubmit={criarRede}>
                <div className="rede-grade-2">
                  <label className="rede-campo">
                    <span>Apelido (@nick)</span>
                    <input
                      className="campo"
                      placeholder="Ex.: paulo"
                      value={nick}
                      disabled={!estado.chaveiro_ok || criando}
                      onChange={(e) => setNick(e.target.value)}
                    />
                  </label>
                  <label className="rede-campo">
                    <span>Porta TCP</span>
                    <input
                      type="number"
                      min={1024}
                      max={65535}
                      className="campo mono"
                      value={portaCriar}
                      disabled={!estado.chaveiro_ok || criando}
                      onChange={(e) => setPortaCriar(e.target.value)}
                    />
                  </label>
                </div>
                {!portaCriarValida && (
                  <p className="dica" style={{ margin: 0, color: "var(--t-red)" }}>
                    Informe uma porta TCP válida entre 1024 e 65535.
                  </p>
                )}

                <div className="rede-campo">
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <span>Interfaces privadas / Tailscale para escuta</span>
                    <button
                      type="button"
                      className="btn-icone mini"
                      title="Recarregar interfaces de rede"
                      aria-label="Recarregar interfaces de rede"
                      onClick={() => carregar(true, { forcar: true, recarregarInterfaces: true })}
                    >
                      <RefreshCw size={13} />
                    </button>
                  </div>
                  {interfaces.length > 0 ? (
                    <div className="rede-interfaces">
                      {interfaces.map((iface) => {
                        const marcada = ifacesCriar.includes(iface.ip);
                        const badge = infoBadgeRota(iface.rota);
                        return (
                          <label
                            key={`${iface.nome}-${iface.ip}`}
                            className={`rede-interface-item${marcada ? " marcada" : ""}`}
                          >
                            <input
                              type="checkbox"
                              checked={marcada}
                              disabled={!estado.chaveiro_ok || criando}
                              onChange={() => {
                                setIfacesCriarTocadas(true);
                                alternarLista(iface.ip, ifacesCriar, setIfacesCriar);
                              }}
                            />
                            <div className="rede-interface-info">
                              <span className="rede-interface-ip">{iface.ip}</span>
                              <span className="rede-interface-nome">{iface.nome}</span>
                              <span className={`selo ${badge.cor}`}>{badge.rotulo}</span>
                            </div>
                          </label>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="dica" style={{ margin: "4px 0 0" }}>
                      Nenhuma interface privada (LAN ou Tailscale) detectada agora. Conecte-se a uma rede privada ou
                      Tailscale e atualize.
                    </p>
                  )}
                </div>

                {workspacesLocaisCriar.length > 0 && (
                  <div className="rede-campo">
                    <div className="rede-optin-cab">
                      <span>Workspaces para publicar na rede agora ({workspacesIniciaisCriar.length} de {workspacesLocaisCriar.length})</span>
                      <div className="rede-optin-atalhos">
                        <button
                          type="button"
                          className="btn rede-btn-discreto"
                          disabled={!estado.chaveiro_ok || criando}
                          onClick={() => setWorkspacesIniciaisCriar(workspacesLocaisCriar.map((b) => b.chave))}
                        >
                          Marcar todas
                        </button>
                        <button
                          type="button"
                          className="btn rede-btn-discreto"
                          disabled={!estado.chaveiro_ok || criando || workspacesIniciaisCriar.length === 0}
                          onClick={() => setWorkspacesIniciaisCriar([])}
                        >
                          Nenhuma
                        </button>
                      </div>
                    </div>
                    <p className="dica" style={{ margin: "0 0 4px" }}>
                      Por padrão, todos os workspaces ficam só neste PC (fora da rede). Marque apenas os que quiser
                      publicar na rede agora.
                    </p>
                    <div className="rede-optin-lista">
                      {workspacesLocaisCriar.map((b) => {
                        const marcada = workspacesIniciaisCriar.includes(b.chave);
                        return (
                          <label
                            key={b.chave}
                            className={`rede-optin-item${marcada ? " marcada" : ""}`}
                          >
                            <input
                              type="checkbox"
                              checked={marcada}
                              disabled={!estado.chaveiro_ok || criando}
                              onChange={() =>
                                alternarLista(b.chave, workspacesIniciaisCriar, setWorkspacesIniciaisCriar)
                              }
                            />
                            <div className="rede-optin-info">
                              <span className="rede-optin-nome">{b.nome}</span>
                              {b.caminho && <span className="rede-optin-caminho">{b.caminho}</span>}
                            </div>
                          </label>
                        );
                      })}
                    </div>
                  </div>
                )}

                <div className="rede-acoes">
                  <button
                    type="submit"
                    className="btn primario"
                    disabled={!estado.chaveiro_ok || criando || !nick.trim() || !portaCriarValida}
                  >
                    <Network size={14} /> {criando ? "Criando Warp…" : "Criar Warp"}
                  </button>
                </div>
              </form>
            </div>
          ) : (
            <div className="auto-bloco">
              <div className="auto-cabeca">
                <UserPlus size={16} />
                <strong>Entrar no Warp</strong>
              </div>
              <p className="dica">
                No computador que já está no Warp, abra <b>Configurações → Warp → Parear novo aparelho</b> e escolha
                um dos métodos abaixo:
              </p>

              <div className="rede-alerta info">
                <ShieldCheck size={16} />
                <div className="rede-alerta-corpo">
                  <p>
                    Ao entrar, nenhum workspace será baixado automaticamente — depois escolha em <b>Workspaces</b>{" "}
                    exatamente quais quer sincronizar neste computador.
                  </p>
                </div>
              </div>

              {erroPareamento && (
                <div className="rede-alerta erro" role="alert">
                  <AlertTriangle size={16} />
                  <div className="rede-alerta-corpo">
                    <strong>Falha no pareamento</strong>
                    <p>{erroPareamento}</p>
                  </div>
                </div>
              )}

              <div className="rede-abas">
                <button
                  type="button"
                  className={`rede-aba${modoEntrar === "qr" ? " ativa" : ""}`}
                  onClick={() => setModoEntrar("qr")}
                >
                  <QrCode size={14} /> Via QR Code
                </button>
                <button
                  type="button"
                  className={`rede-aba${modoEntrar === "pake" ? " ativa" : ""}`}
                  onClick={() => setModoEntrar("pake")}
                >
                  <Link2 size={14} /> Via código curto (PAKE)
                </button>
              </div>

              <form className="rede-form" onSubmit={entrarNaRede}>
                {modoEntrar === "qr" ? (
                  <label className="rede-campo">
                    <span>Payload do QR Code</span>
                    <textarea
                      className="campo rede-textarea"
                      placeholder="Cole aqui o texto/JSON do QR Code gerado no outro aparelho…"
                      value={qrPayload}
                      disabled={!estado.chaveiro_ok || entrando}
                      onChange={(e) => setQrPayload(e.target.value)}
                    />
                  </label>
                ) : (
                  <>
                    <label className="rede-campo">
                      <span>Endereço do outro computador (IP:porta)</span>
                      <input
                        className="campo mono"
                        placeholder="Ex.: 192.168.1.25:7478 ou 100.64.0.10:7478"
                        value={enderecoPake}
                        disabled={!estado.chaveiro_ok || entrando}
                        onChange={(e) => setEnderecoPake(e.target.value)}
                      />
                    </label>
                    <label className="rede-campo">
                      <span>Código curto temporário</span>
                      <input
                        className="campo mono"
                        placeholder="XXX-XXX-XXX"
                        value={codigoCurto}
                        disabled={!estado.chaveiro_ok || entrando}
                        onChange={(e) => setCodigoCurto(e.target.value)}
                      />
                    </label>
                  </>
                )}

                <div className="rede-grade-2">
                  <label className="rede-campo">
                    <span>Nome deste aparelho (opcional)</span>
                    <input
                      className="campo"
                      placeholder={estado.device_nome ?? "Ex.: Notebook Windows, Desktop Escritório"}
                      value={nomeDispositivo}
                      disabled={!estado.chaveiro_ok || entrando}
                      onChange={(e) => setNomeDispositivo(e.target.value)}
                    />
                  </label>
                  <label className="rede-campo">
                    <span>Porta TCP local</span>
                    <input
                      type="number"
                      min={1024}
                      max={65535}
                      className="campo mono"
                      value={portaEntrar}
                      disabled={!estado.chaveiro_ok || entrando}
                      onChange={(e) => setPortaEntrar(e.target.value)}
                    />
                  </label>
                </div>
                {!portaEntrarValida && (
                  <p className="dica" style={{ margin: 0, color: "var(--t-red)" }}>
                    Informe uma porta TCP válida entre 1024 e 65535.
                  </p>
                )}

                <div className="rede-campo">
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <span>Interfaces privadas / Tailscale deste computador</span>
                    <button
                      type="button"
                      className="btn-icone mini"
                      title="Recarregar interfaces de rede"
                      aria-label="Recarregar interfaces de rede"
                      onClick={() => carregar(true, { forcar: true, recarregarInterfaces: true })}
                    >
                      <RefreshCw size={13} />
                    </button>
                  </div>
                  {interfaces.length > 0 ? (
                    <div className="rede-interfaces">
                      {interfaces.map((iface) => {
                        const marcada = ifacesEntrar.includes(iface.ip);
                        const badge = infoBadgeRota(iface.rota);
                        return (
                          <label
                            key={`entrar-${iface.nome}-${iface.ip}`}
                            className={`rede-interface-item${marcada ? " marcada" : ""}`}
                          >
                            <input
                              type="checkbox"
                              checked={marcada}
                              disabled={!estado.chaveiro_ok || entrando}
                              onChange={() => {
                                setIfacesEntrarTocadas(true);
                                alternarLista(iface.ip, ifacesEntrar, setIfacesEntrar);
                              }}
                            />
                            <div className="rede-interface-info">
                              <span className="rede-interface-ip">{iface.ip}</span>
                              <span className="rede-interface-nome">{iface.nome}</span>
                              <span className={`selo ${badge.cor}`}>{badge.rotulo}</span>
                            </div>
                          </label>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="dica" style={{ margin: "4px 0 0" }}>
                      Nenhuma interface privada detectada no momento.
                    </p>
                  )}
                </div>

                <div className="rede-acoes">
                  <button
                    type="submit"
                    className="btn primario"
                    disabled={
                      !estado.chaveiro_ok ||
                      entrando ||
                      !portaEntrarValida ||
                      (modoEntrar === "qr" ? !qrPayload.trim() : !enderecoPake.trim() || !codigoCurto.trim())
                    }
                  >
                    <UserPlus size={14} />{" "}
                    {entrando
                      ? "Conectando…"
                      : modoEntrar === "qr"
                        ? "Entrar via QR Code"
                        : "Conectar e gerar código SAS"}
                  </button>
                </div>
              </form>
            </div>
          )}
        </>
      )}

      {/* ==================== ESTADO ATIVA OU PAUSADA ==================== */}
      {estado.estado !== "desligada" && (
        <>
          {/* Cabeçalho com identidade, estado e ações principais */}
          <div className={`rede-cabeca ${estado.estado}`}>
            <div className="rede-identidade">
              <div className="rede-identidade-linha">
                <span className="rede-handle">
                  @{estado.nick ?? "rede"}
                  {estado.tag && <span className="rede-handle-tag">#{estado.tag}</span>}
                </span>
                {estado.estado === "ativa" ? (
                  <span className="tag cor-green">✓ Warp ativo</span>
                ) : (
                  <span className="tag cor-yellow">
                    ⏸ Warp pausado · {rotuloPendencias(estado.pendencias_sync)}
                  </span>
                )}
              </div>
              <div className="rede-meta">
                <span>
                  Este aparelho: <strong>{estado.device_nome ?? "Local"}</strong> ({rotuloOs(estado.os)})
                </span>
                <span>· Porta {estado.porta}</span>
                {estado.controle_remoto_bloqueado && (
                  <span className="selo cor-red">controle remoto bloqueado</span>
                )}
              </div>
            </div>

            <div className="rede-acoes">
              <button
                type="button"
                className="btn"
                disabled={alternandoEstado}
                onClick={alternarPausa}
              >
                {estado.estado === "ativa" ? (
                  <>
                    <Pause size={14} /> Pausar Warp
                  </>
                ) : (
                  <>
                    <Play size={14} /> Retomar Warp
                  </>
                )}
              </button>
              <button
                type="button"
                className="btn perigo"
                disabled={alternandoEstado || saindo}
                onClick={sairDoWarp}
                title="Sai do Warp neste aparelho sem apagar nenhum documento, conversa, nota ou workspace"
              >
                <LogOut size={14} /> {saindo ? "Saindo…" : "Sair do Warp…"}
              </button>
              {estado.estado === "ativa" && localEhAdmin && !janelaServidorAberta && (
                <button
                  type="button"
                  className="btn primario"
                  disabled={ocupadoPareamento}
                  onClick={() => setConfigurandoPareamento((v) => !v)}
                >
                  <UserPlus size={14} /> {configurandoPareamento ? "Fechar opções" : "Parear novo aparelho"}
                </button>
              )}
            </div>
          </div>

          {/* Seletor explícito de papel antes de abrir a janela de pareamento */}
          {estado.estado === "ativa" && localEhAdmin && !janelaServidorAberta && configurandoPareamento && (
            <div className="rede-pareamento">
              <div className="auto-cabeca">
                <UserPlus size={16} />
                <strong>Abrir pareamento — escolha o papel do novo dispositivo</strong>
              </div>
              <p className="dica" style={{ margin: 0 }}>
                O papel escolhido aqui é fixado pelo administrador: o novo dispositivo não pode solicitar privilégios maiores.
              </p>

              <div className="rede-papeis" role="radiogroup" aria-label="Papel do novo dispositivo">
                {OPCOES_PAPEL_PAREAMENTO.map((op) => (
                  <label
                    key={op.id}
                    className={`rede-papel-opcao${papelPareamento === op.id ? " ativo" : ""}`}
                  >
                    <input
                      type="radio"
                      name="papel-pareamento"
                      checked={papelPareamento === op.id}
                      onChange={() => setPapelPareamento(op.id)}
                    />
                    <div className="rede-papel-texto">
                      <strong>{op.nome}</strong>
                      <small>{op.descricao}</small>
                    </div>
                  </label>
                ))}
              </div>

              {papelPareamento === "companion" && (
                <div className="rede-campo">
                  <span>Workspaces liberados para o celular</span>
                  {workspacesParaCompanion.length > 0 ? (
                    <div className="rede-workspaces-lista">
                      {workspacesParaCompanion.map((b) => {
                        const marcada = workspacesAutorizadas.includes(b.id);
                        return (
                          <label
                            key={b.id}
                            title={b.id}
                            className={`rede-workspace-chip${marcada ? " marcada" : ""}`}
                          >
                            <input
                              type="checkbox"
                              checked={marcada}
                              onChange={() => alternarLista(b.id, workspacesAutorizadas, setWorkspacesAutorizadas)}
                            />
                            {rotuloWorkspaceCompanion(b.id)}
                          </label>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="dica" style={{ margin: 0 }}>
                      Nenhum workspace está compartilhado na Rede Pessoal ainda. Você pode parear assim e liberar os
                      workspaces depois, no card do celular em Dispositivos.
                    </p>
                  )}
                </div>
              )}

              <div className="rede-acoes">
                <button
                  type="button"
                  className="btn primario"
                  disabled={ocupadoPareamento}
                  onClick={iniciarPareamento}
                >
                  <QrCode size={14} /> {ocupadoPareamento ? "Abrindo…" : "Abrir pareamento"}
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={ocupadoPareamento}
                  onClick={() => setConfigurandoPareamento(false)}
                >
                  Cancelar
                </button>
              </div>
            </div>
          )}

          {/* Painel de pareamento ativo (janela aberta no dispositivo confiável) */}
          {janelaServidorAberta && (
            <div className="rede-pareamento">
              <div className="auto-cabeca">
                <QrCode size={16} />
                <strong>Pareamento aberto</strong>
                {papelAtivoPareamento && (
                  <span className="tag cor-purple">{rotuloPapel(papelAtivoPareamento)}</span>
                )}
                {expiraPareamento && (
                  <span className="tag cor-blue">
                    expira em {formatarContagem(expiraPareamento, agoraUnix)}
                  </span>
                )}
                <span className="tag cor-gray">
                  {tentativasRestantes} {tentativasRestantes === 1 ? "tentativa restante" : "tentativas restantes"}
                </span>
                <button
                  type="button"
                  className="btn"
                  disabled={ocupadoPareamento}
                  onClick={cancelarPareamento}
                >
                  <X size={14} /> Cancelar
                </button>
              </div>

              {erroPareamento && (
                <div className="rede-alerta erro" role="alert" style={{ marginBottom: 0 }}>
                  <AlertTriangle size={16} />
                  <div className="rede-alerta-corpo">
                    <strong>Tentativa de pareamento recusada</strong>
                    <p>{erroPareamento}</p>
                  </div>
                </div>
              )}

              {/* Cartão de aprovação humana obrigatória — funciona para PAKE (com SAS) e QR Code */}
              {aprovacaoPendente && (
                <div className="rede-sas-cartao" role="alertdialog" aria-label="Aprovar novo aparelho">
                  <strong>
                    {aprovacaoPendente.metodo === "qr"
                      ? "Pedido via QR Code aguardando sua aprovação"
                      : aprovacaoPendente.metodo === "ingresso_direto"
                        ? "Aparelho quer conectar ao Warp — confira o código de 6 dígitos"
                        : "Novo aparelho aguardando aprovação — confira o SAS de 6 dígitos"}
                  </strong>
                  <div className="rede-meta">
                    <span>
                      Aparelho candidato: <strong>{aprovacaoPendente.candidato_nome || "Desconhecido"}</strong>
                      {aprovacaoPendente.candidato_os && ` (${rotuloOs(aprovacaoPendente.candidato_os)})`}
                    </span>
                    <span className="selo cor-purple">{rotuloPapel(aprovacaoPendente.papel)}</span>
                    <span className="selo cor-blue">
                      {aprovacaoPendente.metodo === "qr"
                        ? "QR Code"
                        : aprovacaoPendente.metodo === "ingresso_direto"
                          ? "Ingresso direto"
                          : "PAKE"}
                    </span>
                    {aprovacaoPendente.origem_ip && <span className="selo">IP {aprovacaoPendente.origem_ip}</span>}
                  </div>
                  {aprovacaoPendente.metodo === "qr" ? (
                    <p className="dica" style={{ margin: 0, color: "var(--texto)" }}>
                      Confirme apenas se você acabou de escanear ou colar o QR Code no aparelho acima.
                    </p>
                  ) : (
                    <>
                      <p className="dica" style={{ margin: 0, color: "var(--texto)" }}>
                        Só clique em <b>Confirmar e autorizar</b> se os 6 dígitos abaixo forem idênticos aos exibidos no novo computador:
                      </p>
                      {aprovacaoPendente.sas && (
                        <div className="rede-sas-digitos">{aprovacaoPendente.sas}</div>
                      )}
                    </>
                  )}
                  <div className="rede-acoes">
                    <button
                      type="button"
                      className="btn primario"
                      disabled={confirmandoSas}
                      onClick={() => responderAprovacao(aprovacaoPendente.sessao_id, true, aprovacaoPendente.metodo)}
                    >
                      <Check size={14} /> Confirmar e autorizar
                    </button>
                    <button
                      type="button"
                      className="btn perigo"
                      disabled={confirmandoSas}
                      onClick={() => responderAprovacao(aprovacaoPendente.sessao_id, false, aprovacaoPendente.metodo)}
                    >
                      <X size={14} /> Recusar
                    </button>
                  </div>
                </div>
              )}

              {pareamentoSessao ? (
                <div className="rede-pareamento-corpo">
                  {pareamentoSessao.qr_svg && (
                    <div className="rede-qr-quadro">
                      <img src={dataUriSvgSeguro(pareamentoSessao.qr_svg)} alt="QR Code de pareamento" />
                    </div>
                  )}

                  <div className="rede-pareamento-detalhes">
                    {pareamentoSessao.codigo_curto && (
                      <div>
                        <div className="rede-meta" style={{ marginBottom: 4 }}>Código curto (PAKE)</div>
                        <div className="rede-acoes">
                          <span className="rede-codigo-curto">{pareamentoSessao.codigo_curto}</span>
                          <button
                            type="button"
                            className="btn"
                            onClick={() => copiarTexto(pareamentoSessao.codigo_curto, "Código curto copiado.")}
                          >
                            <Copy size={14} /> Copiar código
                          </button>
                          {pareamentoSessao.qr_payload && (
                            <button
                              type="button"
                              className="btn"
                              onClick={() => copiarTexto(pareamentoSessao.qr_payload, "Payload do QR Code copiado.")}
                            >
                              <Copy size={14} /> Copiar payload QR
                            </button>
                          )}
                        </div>
                      </div>
                    )}

                    {enderecosPareamento.length > 0 && (
                      <div>
                        <div className="rede-meta" style={{ marginBottom: 4 }}>Endereços candidatos</div>
                        <div className="rede-enderecos">
                          {enderecosPareamento.map((end) => (
                            <button
                              key={end}
                              type="button"
                              className="rede-endereco-chip"
                              title="Clique para copiar o endereço"
                              onClick={() => copiarTexto(end, `Endereço ${end} copiado.`)}
                            >
                              {end} <Copy size={11} />
                            </button>
                          ))}
                        </div>
                      </div>
                    )}

                    {pareamentoSessao.fingerprint_sha256 && (
                      <div className="rede-meta">
                        <span>Impressão digital TLS:</span>
                        <code>
                          {pareamentoSessao.fingerprint_sha256.slice(0, 16)}…{pareamentoSessao.fingerprint_sha256.slice(-8)}
                        </code>
                      </div>
                    )}
                  </div>
                </div>
              ) : (
                <p className="dica" style={{ margin: 0 }}>
                  Janela de pareamento ativa em segundo plano. Por segurança, o QR Code e o código curto só são exibidos
                  no momento da abertura — se precisar vê-los novamente, cancele e abra um novo pareamento.
                </p>
              )}
            </div>
          )}

          {/* Resumo compacto de Selective Sync por máquina */}
          <div className="auto-bloco">
            <div className="auto-cabeca">
              <Package size={16} />
              <strong>Workspaces no Warp</strong>
              {aoIrWorkspaces && (
                <button
                  type="button"
                  className="btn rede-btn-compacto"
                  style={{ marginLeft: "auto" }}
                  onClick={aoIrWorkspaces}
                >
                  Gerenciar em Workspaces
                </button>
              )}
            </div>
            <p className="rede-resumo-contagem">
              {qtdSincronizandoAqui} sincronizando aqui · {qtdDisponiveisOutros}{" "}
              {qtdDisponiveisOutros === 1 ? "disponível" : "disponíveis"} em outros PCs · {qtdLocaisFora}{" "}
              {qtdLocaisFora === 1 ? "local" : "locais"}
            </p>
            {workspacesRede.length > 0 ? (
              <div className="rede-resumo-lista">
                {workspacesLocaisResumo.length > 0 && (
                  <>
                    <div className="rede-resumo-subtitulo">Nesta máquina</div>
                    {workspacesLocaisResumo.map(renderLinhaWorkspaceResumo)}
                  </>
                )}
                {workspacesOutrosPcsResumo.length > 0 && (
                  <>
                    <div className="rede-resumo-subtitulo">Disponíveis em outros PCs</div>
                    {workspacesOutrosPcsResumo.map(renderLinhaWorkspaceResumo)}
                  </>
                )}
              </div>
            ) : (
              <p className="dica" style={{ marginBottom: 0 }}>
                Nenhum workspace encontrado neste computador ou no Warp.
              </p>
            )}
          </div>

          {/* Configurações de transporte e segurança */}
          <h4>Transporte e segurança</h4>
          <div className="auto-bloco">
            <div className="auto-cabeca">
              <Network size={16} />
              <strong>Interfaces privadas e porta TCP</strong>
              <button
                type="button"
                className="btn-icone mini"
                title="Recarregar interfaces de rede"
                aria-label="Recarregar interfaces de rede"
                onClick={() => carregar(true, { forcar: true, recarregarInterfaces: true })}
              >
                <RefreshCw size={13} />
              </button>
            </div>
            <p className="dica">
              O atelier vincula apenas às interfaces privadas/Tailscale marcadas abaixo (nunca em <code>0.0.0.0</code>).
            </p>

            <div className="rede-form" style={{ maxWidth: "100%" }}>
              <div className="rede-interfaces">
                {interfacesParaTransporte.map((iface) => {
                  const marcada = ifacesCfg.includes(iface.ip);
                  const badge = infoBadgeRota(iface.rota);
                  return (
                    <label
                      key={`${iface.nome}-${iface.ip}`}
                      className={`rede-interface-item${marcada ? " marcada" : ""}`}
                    >
                      <input
                        type="checkbox"
                        checked={marcada}
                        disabled={salvandoTransporte}
                        onChange={() => alternarLista(iface.ip, ifacesCfg, setIfacesCfg)}
                      />
                      <div className="rede-interface-info">
                        <span className="rede-interface-ip">{iface.ip}</span>
                        <span className="rede-interface-nome">{iface.nome}</span>
                        <span className={`selo ${badge.cor}`}>{badge.rotulo}</span>
                      </div>
                    </label>
                  );
                })}
                {interfacesParaTransporte.length === 0 && (
                  <p className="dica" style={{ margin: 0 }}>
                    Nenhuma interface privada detectada no momento.
                  </p>
                )}
              </div>

              <div className="rede-acoes">
                <label className="auto-campos" style={{ margin: 0 }}>
                  Porta TCP
                  <input
                    type="number"
                    min={1024}
                    max={65535}
                    className="mono"
                    style={{ width: 92 }}
                    value={portaCfg}
                    disabled={salvandoTransporte}
                    onChange={(e) => setPortaCfg(e.target.value)}
                  />
                </label>
                <button
                  type="button"
                  className="btn primario"
                  disabled={!transporteMudou || !portaCfgValida || salvandoTransporte}
                  onClick={salvarTransporte}
                >
                  {salvandoTransporte ? "Aplicando…" : "Aplicar transporte"}
                </button>
              </div>
              {!portaCfgValida && (
                <p className="dica" style={{ margin: 0, color: "var(--t-red)" }}>
                  Informe uma porta TCP válida entre 1024 e 65535.
                </p>
              )}
            </div>
          </div>

          <div className="auto-bloco">
            <div className="auto-cabeca">
              <Radio size={16} />
              <strong>Descoberta cega na LAN (UDP)</strong>
              <Interruptor
                ligado={estado.descoberta_lan}
                aoMudar={(v) => salvandoToggle === null && mudarDescobertaLan(v)}
              />
            </div>
            <p className="dica" style={{ marginBottom: 0 }}>
              Acelera a localização de pares na mesma rede local usando pacotes UDP multicast opacos (sem mDNS, sem
              nome do computador e sem vazar sistema operacional).
            </p>
          </div>

          <div className="auto-bloco">
            <div className="auto-cabeca">
              <ShieldBan size={16} />
              <strong>Bloquear controle remoto</strong>
              <Interruptor
                ligado={estado.controle_remoto_bloqueado}
                aoMudar={(v) => salvandoToggle === null && mudarControleRemoto(v)}
              />
            </div>
            <p className="dica" style={{ marginBottom: 0 }}>
              Interruptor de emergência (kill-switch): bloqueia imediatamente qualquer comando remoto ou assinatura de
              conversa vindo de outros aparelhos, mantendo apenas a sincronização local.
            </p>
          </div>

          <ConfigTelaRemota
            dispositivos={estado.dispositivos}
            controleRemotoBloqueado={estado.controle_remoto_bloqueado}
          />

          {/* Dispositivos do Warp */}
          <h4>Dispositivos do Warp ({dispositivosOrdenados.length})</h4>
          <div className="rede-dispositivos">
            {dispositivosOrdenados.map((d) => {
              const ehLocal = d.device_id === estado.device_id;
              const statusInfo = infoStatusDispositivo(d.status);
              const podeRevogar = localEhAdmin && !ehLocal && (d.status === "ativo" || d.status === "suspenso");
              const podeEditarWorkspaces = localEhAdmin && d.papel === "companion" && d.status === "ativo";
              const podeVerTela =
                !ehLocal &&
                d.papel === "par" &&
                d.status === "ativo" &&
                d.online &&
                estado.estado === "ativa" &&
                estado.runtime_ativo !== false;
              return (
                <div
                  key={d.device_pub_hex}
                  className={`rede-disp-linha${d.status !== "ativo" ? " inativo" : ""}`}
                >
                  <IconeDispositivo papel={d.papel} />
                  <div className="rede-disp-info">
                    <div className="rede-disp-topo">
                      <strong>{d.nome}</strong>
                      {ehLocal && <span className="selo cor-blue">este aparelho</span>}
                      {ehLocal && estado.estado === "pausada" && <span className="selo cor-yellow">pausado</span>}
                      {ehLocal && estado.estado === "ativa" && estado.runtime_ativo === false && (
                        <span className="selo cor-yellow">iniciando</span>
                      )}
                      {ehLocal && estado.estado === "ativa" && estado.runtime_ativo !== false && (
                        <span className="selo cor-green">online (este PC)</span>
                      )}
                      <span className="selo cor-gray">{rotuloPapel(d.papel)}</span>
                      {d.os && <span className="selo cor-gray">{rotuloOs(d.os)}</span>}
                      <span className={`selo cor-${statusInfo.cor}`}>{statusInfo.rotulo}</span>
                      {!ehLocal && d.status === "ativo" && (
                        <span className={`selo ${d.online ? "cor-green" : "cor-gray"}`}>
                          {d.online ? `online · ${rotuloRota(d.rota)}` : "offline"}
                        </span>
                      )}
                      {!ehLocal && d.status === "ativo" && !d.online && d.ultimo_erro?.gravidade === "atencao" && (
                        <span className="selo cor-red" title={d.ultimo_erro.texto}>
                          ⚠ atenção
                        </span>
                      )}
                    </div>
                    {!ehLocal && d.status === "ativo" && !d.online && d.ultimo_erro && (
                      <div className="rede-disp-meta">
                        <span
                          className={d.ultimo_erro.gravidade === "atencao" ? "rede-diag-texto atencao" : "rede-diag-texto"}
                        >
                          {d.ultimo_erro.gravidade === "atencao" ? "" : "offline · "}
                          {d.ultimo_erro.texto}
                        </span>
                        <span>
                          · {formatarHoraUnix(d.ultimo_erro.em)}
                          {d.ultimo_erro.tentativas > 1 ? ` · ${d.ultimo_erro.tentativas} tentativas` : ""}
                        </span>
                        {d.ultimo_erro.gravidade === "atencao" && CODIGOS_SAIR_E_PAREAR.has(d.ultimo_erro.codigo) && (
                          <button
                            type="button"
                            className="btn perigo"
                            disabled={alternandoEstado || saindo}
                            onClick={sairDoWarp}
                            title="Sai do Warp neste aparelho (sem apagar seus dados) para parear de novo"
                          >
                            <LogOut size={12} /> Sair e parear de novo
                          </button>
                        )}
                      </div>
                    )}
                    <div className="rede-disp-meta">
                      <span>
                        Vigência:{" "}
                        {d.vigencia_valida
                          ? `válida até ${formatarDataUnix(d.vigencia_expira_em)}`
                          : d.vigencia_expira_em
                            ? `expirada/inválida (${formatarDataUnix(d.vigencia_expira_em)})`
                            : "sem atestado válido"}
                      </span>
                      {d.capacidades.includes("admin") && <span>· admin</span>}
                    </div>
                    {d.papel === "companion" && d.status === "ativo" && (
                      <div className="rede-disp-meta">
                        {(d.bancadas_autorizadas ?? []).length > 0 ? (
                          <span>
                            Workspaces liberados:{" "}
                            {(d.bancadas_autorizadas ?? []).map((id) => rotuloWorkspaceCompanion(id)).join(", ")}
                          </span>
                        ) : (
                          <span style={{ color: "var(--t-yellow)" }}>Nenhum workspace liberado</span>
                        )}
                      </div>
                    )}
                    {d.papel === "companion" && d.status === "ativo" && (
                      <div className="rede-disp-meta">
                        <label
                          className={`rede-workspace-chip${d.somente_leitura ? "" : " marcada"}`}
                          title="Desmarque para o celular só ler: sem enviar mensagens nem aprovar permissões. A aprovação de comandos continua exigindo a biometria do celular."
                        >
                          <input
                            type="checkbox"
                            checked={!d.somente_leitura}
                            disabled={!localEhAdmin || salvandoLeituraId === d.device_id}
                            onChange={(e) => alternarEscritaCompanion(d, e.target.checked)}
                          />
                          Permitir escrever e aprovar permissões
                        </label>
                      </div>
                    )}
                    {editandoWorkspacesId === d.device_id && (
                      <div className="rede-campo">
                        {workspacesParaCompanion.length > 0 || workspacesEdicao.length > 0 ? (
                          <div className="rede-workspaces-lista">
                            {[
                              ...workspacesParaCompanion.map((b) => b.id),
                              ...workspacesEdicao.filter((id) => !workspacesParaCompanion.some((b) => b.id === id)),
                            ].map((id) => {
                              const marcada = workspacesEdicao.includes(id);
                              return (
                                <label
                                  key={id}
                                  title={id}
                                  className={`rede-workspace-chip${marcada ? " marcada" : ""}`}
                                >
                                  <input
                                    type="checkbox"
                                    checked={marcada}
                                    disabled={salvandoWorkspacesId === d.device_id}
                                    onChange={() => alternarLista(id, workspacesEdicao, setWorkspacesEdicao)}
                                  />
                                  {rotuloWorkspaceCompanion(id)}
                                </label>
                              );
                            })}
                          </div>
                        ) : (
                          <p className="dica" style={{ margin: 0 }}>
                            Nenhum workspace está compartilhado na Rede Pessoal para liberar.
                          </p>
                        )}
                        <div className="rede-acoes">
                          <button
                            type="button"
                            className="btn primario"
                            disabled={salvandoWorkspacesId === d.device_id}
                            onClick={() => salvarWorkspacesCompanion(d)}
                          >
                            {salvandoWorkspacesId === d.device_id ? "Salvando…" : "Salvar"}
                          </button>
                          <button
                            type="button"
                            className="btn"
                            disabled={salvandoWorkspacesId === d.device_id}
                            onClick={() => setEditandoWorkspacesId(null)}
                          >
                            Cancelar
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                  {podeVerTela && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => abrir({ v: "tela", peer: d.device_id, nome: d.nome }, true, true)}
                      title={`Abrir tela remota de ${d.nome}`}
                    >
                      <Monitor size={14} /> Ver tela
                    </button>
                  )}
                  {podeEditarWorkspaces && (
                    <button
                      type="button"
                      className="btn"
                      disabled={salvandoWorkspacesId === d.device_id}
                      onClick={() => abrirEditorWorkspaces(d)}
                    >
                      <Smartphone size={14} /> Workspaces
                    </button>
                  )}
                  {podeRevogar && (
                    <button
                      type="button"
                      className="btn perigo"
                      disabled={revogandoId === d.device_pub_hex}
                      onClick={() => revogarDispositivo(d)}
                    >
                      <ShieldBan size={14} /> {revogandoId === d.device_pub_hex ? "Revogando…" : "Revogar"}
                    </button>
                  )}
                </div>
              );
            })}
            {dispositivosOrdenados.length === 0 && (
              <p className="dica">Nenhum dispositivo registrado no catálogo desta rede.</p>
            )}
          </div>
        </>
      )}
    </>
  );
}
