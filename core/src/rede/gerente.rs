//! Orquestrador central da Rede Pessoal do Atelier (`RedeGerente`, Fatia 2).
//!
//! Coordena:
//! - Estado *opt-in* (`desligada` | `ativa` | `pausada`): zero porta TCP/UDP e zero task
//!   enquanto `estado != "ativa"`;
//! - Criação da rede pessoal com semente offline (nunca gravada em disco) e chaves no chaveiro
//!   nativo do SO (zero fallback em arquivo);
//! - Modo Offline (`pausar_rede` / `retomar_rede`) sem desparear nem revogar;
//! - Pareamento isolado (`ALPN atelier-pair/1`) via PAKE + SAS de 6 dígitos e via QR Code +
//!   fingerprint SHA-256 exato, com detecção e resolução explícita de conflitos de bancadas;
//! - Revogação de dispositivo com invalidação em cascata, rotação obrigatória de chaves e
//!   listagem somente de nomes dos segredos locais do cofre para troca recomendada;
//! - Autenticação mTLS (`ALPN atelier-sync/1`) via [`ValidadorCatalogo`] com fechamento
//!   silencioso em qualquer violação.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio_rustls::client::TlsStream as ClientTlsStream;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::workspace::{self, Config, ConfigRede, slug_pasta};
use crate::sync::arquivos as sync_arquivos;
use crate::sync::identidade::{DeviceLocal, agora_ms, os_normalizado};

use super::carga::{
    FilaCarga, ItemFilaCarga, PrioridadeCarga, TIMEOUT_CHUNK_EM_VOO, TransferenciaAtivaUi,
    carregar_ou_inicializar_staging, finalizar_arquivo_staging_com_modo_e_supressao,
    gravar_chunk_staging, limpar_staging_arquivo, limpar_staging_workspace,
    limpar_staging_orfao_workspace,
};
use super::catalogo::{
    WorkspaceCatalogo, CatalogoDono, ConflitoWorkspaceRegistro, IdentidadeRede, PreferenciaGlobalSync,
};
use super::chaveiro::{
    AVISO_CHAVEIRO_TRANCADO, AnelChavesRede, ChaveiroNativo, CofreChavesRede, chaveiro_trancado,
};
use super::companion_rpc::{self, EstadoCompanion};
use super::cripto::{ChaveSimetrica, abrir_envelope_chave, criar_envelope_chave};
use super::descoberta::{ConfigDescoberta, FiltroAntiReplay, ServicoDescoberta};
use super::log_dispositivos::{
    EstadoConfianca, EventoLogDispositivos, PREFIXO_ESCOPO_CANAL, PayloadArbitrarRaiz,
    PayloadDelegar, PayloadRevogar, PayloadRotacionar, ResultadoMescla, TipoEventoLog,
    mesclar_cadeias, reconstruir_estado, validar_autor_nao_suspenso,
    validar_cobertura_rotacao_canais, validar_vigencia_autor_evento,
};
use super::ingresso_direto::{
    ControladorIngressoDireto, IdentidadeServidorIngresso, MotivoRecusaIngresso,
    atender_ingresso_direto_servidor,
};
use super::pareamento::{
    AprovacaoServidor, ConfirmacaoSas, JanelaPareamento, PacoteBoasVindas, PayloadQrPareamento,
    PedidoAprovacaoPareamento, SolicitacaoDelegacao, atender_pareamento_servidor,
    normalizar_codigo_curto, parear_cliente_por_codigo_com_confirmacao,
    parear_cliente_por_qr_com_confirmacao,
};
use super::protocolo_carga::{
    MensagemCarga, abrir_e_validar_chunk_carga, ler_chunk_local_para_envio,
};
use super::protocolo_p1::{
    CatalogoSyncSelado, FronteiraP1, MensagemP1, RastreadorFronteiraP1, SyncOpsLote,
    abrir_e_validar_catalogo_sync, resolver_autor_para_relay, selar_catalogo_sync,
};
use super::rpc::{
    AcaoConversaRemota, ChatChamarResp, ContextoPoliticaRpc, ConversaAnexoResp, ConversaBastaoCeder,
    ConversaCmdResp, HandoffTelaInfo, MensagemRpc, OperacaoPoliticaRpc, ReservaRpcRequest,
    concluir_rpc_request, ler_anexo_conversa_seguro, reservar_rpc_request, sha256_comando_hex,
    validar_politica_rpc,
};
use super::semente::{CodigoRecuperacao, SementeOffline, dono_id_de_pub};
use super::sync_catalogo::{
    aplicar_payload_catalogo_sync, conciliar_workspaces_com_config, escolher_chave_catalogo_envio,
    montar_payload_catalogo_sync, preparar_chaves_payload_catalogo_sync, validar_envelope_canal,
};
use super::sync_chat::{self, AmbienteRpcChat, CtxChat, EstadoSyncChatRuntime, LoteChat, PedidoChatChamar};
use super::sync_cofre::{
    LoteCofre, aplicar_lote_cofre_remoto, ler_lote_cofre_para_peer, validar_limites_lote_cofre,
    validar_lote_cofre_em_memoria,
};
use super::tela::QuadroTela;
use super::tela_captura::FabricaBackendTela;
use super::tela_detector::{
    self, ConfigDetectorTela, DetectorNativoTela, MAX_RESUMO_CHARS, MAX_TTL_TELA_ATENCAO_SEGS,
    SinalTelaAtencao,
};
use super::tela_seguranca::{ConfigTelaRemota, EstadoConfigTela, PeerTela, TemposTela};
use super::tela_servidor::{AmbienteHospedeiroTela, IdentidadeHospedeiro, RespostaAbrirTela, ServidorTela};
use super::sync_p1::{
    ResultadoAplicacaoLote, aplicar_lote_remoto_com_supressao, caminho_relativo_no_workspace,
    contar_conflitos_texto_workspace, contar_pendencias_workspace, ler_estado_watermark,
    ler_lote_para_peer, ler_ultimo_seq_recebido, max_seq_para_peer, registrar_ack_enviado,
    semear_sync_ops_iniciais, verificar_e_atualizar_encarnacao_peer,
};
use super::watcher::{
    WorkspaceVigiada, ControleWatcher, DEBOUNCE_WATCHER_PADRAO, MapaSupressaoEco, WatcherWorkspaces,
};
use super::tipos::{
    AssinaturaAtestado, AtestadoVigencia, CanalTransporte, EnvelopeChave, ErroRede,
    EstadoDispositivo, EstadoWorker, FonteSync, PapelDispositivo, RegistroDispositivo, ResRede,
    TipoChave, ordenar_fontes_sync, ordenar_fontes_sync_cofre,
};
use super::transporte::{
    CertificadoAnonimo, ConexaoAutenticada, ConexaoEntrada, ConfigHeartbeat,
    ConfigServidorTransporte, IdentidadeTransporte, InterfaceElegivel, LIMITE_FRAME_CONTROLE,
    LIMITE_FRAME_PADRAO, ModoValidacaoPar, OpcoesTransporte, ValidadorConexao,
    aceitar_conexao_entrada_com_ingresso, classificar_ip_privado, conectar_canal_rede, decodificar_hex,
    executar_loop_heartbeat, gerar_certificado_anonimo, hex_minusculo, listar_interfaces_privadas,
    vincular_ouvintes_seletivos,
};
use super::vigencia::{
    assinar_atestado, criar_atestado_inicial, criar_atestado_renovacao, pode_admin_renovar_vencido,
    precisa_renovar, verificar_atestado, verificar_atestado_com_testemunhas,
};
use super::{PAREAMENTO_TTL_SEGS, PORTA_PADRAO};

/// UUID fixo do canal `geral` (escopo `"canal:00000000-0000-4000-8000-000000000001"`).
pub const CANAL_GERAL_UUID: &str = "00000000-0000-4000-8000-000000000001";
/// Identificador do canal do diretório do dono (escopo `"canal:diretorio"`).
pub const CANAL_DIRETORIO_ID: &str = "diretorio";
/// Canais semeados automaticamente na gênese (e no upgrade v0.5.3 → v0.5.4).
const CANAIS_PADRAO: [&str; 2] = [CANAL_GERAL_UUID, CANAL_DIRETORIO_ID];

const ARQUIVO_CATALOGO: &str = "catalogo_dono.db";
const ARQUIVO_CONFIG: &str = "config.toml";
/// Cada quanto a faxina dos envios de anexo do Companion roda (expirados e parciais órfãos).
const INTERVALO_FAXINA_UPLOADS: Duration = Duration::from_secs(60);
const TIMEOUT_CONEXAO_PAREAMENTO: Duration = Duration::from_secs(10);
/// TTL do diagnóstico do chaveiro quando o último resultado foi **OK**.
const TTL_CACHE_DIAGNOSTICO_OK: Duration = Duration::from_secs(60);
/// Cooldown do diagnóstico do chaveiro quando o último resultado foi **erro/trancado**: evita que
/// consultas passivas (`GET /api/rede/estado`) disparem uma tempestade de prompts de senha no SO.
const TTL_CACHE_DIAGNOSTICO_ERRO: Duration = Duration::from_secs(15);
/// TTL do cache curto (com single-flight) de `GET /api/rede/estado`.
const TTL_CACHE_ESTADO_UI: Duration = Duration::from_millis(1000);
const INTERVALO_RENOVACAO_PADRAO: Duration = Duration::from_secs(30 * 60);
const DEBOUNCE_SYNC_PUSH: Duration = Duration::from_millis(60);
const LIMITE_ENDERECOS_POR_PAR: usize = 8;
const COOLDOWN_DESCOBERTA_UDP: Duration = Duration::from_secs(10);
const TIMEOUT_DISCAR_DESCOBERTA_UDP: Duration = Duration::from_secs(4);
const TIMEOUT_DISCAR_RECONEXAO_ADDR: Duration = Duration::from_secs(3);
const ATRASO_INICIAL_RECONEXAO: Duration = Duration::from_millis(250);
const INTERVALO_LOOP_RECONEXAO: Duration = Duration::from_secs(5);
const JANELA_ANTI_PING_PONG: Duration = Duration::from_secs(5);

// ---------- DTOs públicos para API HTTP e UI ----------

/// Estado agregado da Rede Pessoal retornado por `GET /api/rede/estado`.
///
/// **Sem segredos (C3):** nunca inclui `codigo_curto`, `qr_svg` nem `qr_payload`
/// (devolvidos exclusivamente na resposta única de `POST /api/rede/pareamento/iniciar`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EstadoRedeUi {
    pub estado: String,
    pub chaveiro_ok: bool,
    pub chaveiro_erro: Option<String>,
    pub dono_id: Option<String>,
    pub nick: Option<String>,
    pub tag: Option<String>,
    pub device_id: Option<String>,
    pub device_nome: Option<String>,
    pub os: String,
    pub porta: u16,
    pub interfaces: Vec<String>,
    pub descoberta_lan: bool,
    pub controle_remoto_bloqueado: bool,
    pub sinal_atencao: bool,
    pub motivo_atencao: Option<String>,
    pub dispositivos: Vec<DispositivoUi>,
    pub pareamento: PareamentoEstadoUi,
    pub pendencias_sync: u64,
    #[serde(rename = "conflitos_bancada")]
    pub conflitos_workspace: Vec<ConflitoWorkspace>,
    pub p1_em_dia: bool,
    pub conflitos_texto: u64,
    #[serde(default)]
    pub ultimo_handoff: Option<HandoffTelaInfo>,
    #[serde(default)]
    pub p0_pendentes: u64,
    #[serde(default)]
    pub p2_pendentes: u64,
    #[serde(default)]
    pub bytes_pendentes_p0: u64,
    #[serde(default)]
    pub bytes_pendentes_p2: u64,
    #[serde(default)]
    pub taxa_down_bps: u64,
    #[serde(default)]
    pub taxa_up_bps: u64,
    #[serde(default)]
    pub conflitos_arquivo: u64,
    #[serde(default)]
    pub transferencias_ativas: Vec<TransferenciaAtivaUi>,
    #[serde(default)]
    #[serde(rename = "bancadas_rede")]
    pub workspaces_rede: Vec<WorkspaceRedeUi>,
    /// `true` quando listeners/descoberta realmente subiram (diferente de `estado == "ativa"`).
    #[serde(default)]
    pub runtime_ativo: bool,
    /// Último erro ao subir o runtime (chaveiro, porta, interface...), enquanto ele não sobe.
    #[serde(default)]
    pub erro_runtime: Option<String>,
}

/// Visão unificada de uma bancada na Rede Pessoal para o Selective Sync por máquina.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRedeUi {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub nome: String,
    pub na_rede: bool,
    pub presente_local: bool,
    pub caminho_local: Option<String>,
    pub sincronizando: bool,
    pub tem_conflito: bool,
    pub oculta_local: bool,
    pub outros_pares_ativos: usize,
    #[serde(rename = "outros_pares_com_bancada")]
    pub outros_pares_com_workspace: usize,
    pub em_dispositivos: Vec<String>,
}

/// Estado imediato de um pedido de hidratação P0 sob demanda (contrato para rotas HTTP/MCP do Passo 4).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "estado", rename_all = "snake_case")]
pub enum EstadoHidratacao {
    JaLocal,
    EmAndamento {
        #[serde(rename = "bancada_id")]
        workspace_id: String,
        arquivo_uuid: String,
        tamanho_bytes: u64,
        bytes_baixados: u64,
        progresso_pct: u8,
        par_online: bool,
    },
    NaoEncontrado,
}

/// Resumo discreto de arquivos do workspace ainda em download (gancho da Fatia 5).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct ArquivosBaixandoUi {
    pub qtd: u64,
    pub bytes: u64,
}

/// Resultado da pré-checagem de `Assumir aqui` para a UI (`POST /api/rede/conversas/{id}/pre-checar-assumir`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PreChecagemAssumirUi {
    pub pronto: bool,
    pub motivo_bloqueio: Option<String>,
    pub cli_ok: bool,
    pub mcps_faltando: Vec<String>,
    pub precisa_mapear_cwd: bool,
    pub cwd_origem: Option<String>,
    pub cwd_resolvido: Option<String>,
    pub avisos_cross_os: Vec<String>,
    pub p1_em_dia: bool,
    pub mandatario_device_id: String,
    pub mandatario_nome: Option<String>,
    pub mandatario_online: bool,
    pub mandatario_geracao: i64,
    pub ultimo_os: String,
    pub os_atual: String,
    pub arquivos_baixando: ArquivosBaixandoUi,
}

/// Resultado de `POST /api/rede/conversas/{id}/assumir`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultadoAssumir {
    /// `"online"`, `"offline"` ou `"local"`.
    pub modo: String,
    pub nova_geracao: i64,
    pub avisos_cross_os: Vec<String>,
    pub cwd_local: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aviso: Option<String>,
}

/// Resultado de `POST /api/rede/handoff/resolver` (zero geometria/monitor/zoom).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandoffResolvidoUi {
    #[serde(rename = "bancada_caminho")]
    pub workspace_caminho: String,
    #[serde(rename = "bancada_nome")]
    pub workspace_nome: String,
    pub item_id: Option<i64>,
    pub conversa_id: Option<i64>,
}

/// Projeção de um dispositivo para a UI, combinando registro do catálogo, atestado e status online.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DispositivoUi {
    #[serde(flatten)]
    pub registro: RegistroDispositivo,
    pub device_pub_hex: String,
    pub vigencia_emitido_em: Option<i64>,
    pub vigencia_expira_em: Option<i64>,
    pub vigencia_valida: bool,
    pub online: bool,
    pub rota: Option<String>,
    /// `bancada_id` canônicos (UUID) que este `Companion` ativo está autorizado a ver (derivados dos
    /// envelopes `K_bancada` vigentes no log). Vazio para qualquer outro papel/estado.
    #[serde(default)]
    #[serde(rename = "bancadas_autorizadas")]
    pub workspaces_autorizados: Vec<String>,
    /// Só para `Companion` ativo: o celular está restrito a somente leitura (não envia texto nem aprova
    /// permissões). `false` = escrita e permissões liberadas, o padrão nas bancadas autorizadas.
    #[serde(default)]
    pub somente_leitura: bool,
}

/// Pedido de aprovação humana pendente no dispositivo confiável (PAKE ou QR).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AprovacaoPendenteUi {
    pub sessao_id: String,
    /// `"pake"` ou `"qr"`.
    pub metodo: String,
    pub sas: Option<String>,
    pub candidato_nome: String,
    pub candidato_os: String,
    pub papel: PapelDispositivo,
    /// IP de origem do pedido (só no ingresso direto por Nome/IP, `metodo == "ingresso_direto"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origem_ip: Option<String>,
}

/// SAS pendente no lado cliente durante `entrar_na_rede` via PAKE (sobrevive à remontagem da tela).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SasClientePendenteUi {
    pub sessao_id: String,
    pub sas: String,
    pub papel: PapelDispositivo,
}

/// Metadados não-secretos de pareamento expostos em `GET /api/rede/estado`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PareamentoEstadoUi {
    pub ativa: bool,
    pub expira_em: Option<i64>,
    pub tentativas_restantes: u8,
    pub papel_autorizado: Option<PapelDispositivo>,
    pub pendente_aprovacao: Option<AprovacaoPendenteUi>,
    pub sas_cliente_pendente: Option<SasClientePendenteUi>,
}

/// Conflito detectado no 1º pareamento entre uma bancada da rede e uma bancada local com mesmo nome.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ConflitoWorkspace {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub nome_rede: String,
    pub nome_local: String,
    pub caminho_local: String,
    pub tem_cofre: bool,
}

/// Resposta única de criação da Rede Pessoal (contém o `codigo_recuperacao` exibido 1 única vez).
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct ResultadoCriarRede {
    pub codigo_recuperacao: CodigoRecuperacao,
    pub dono_id: String,
    pub nick: String,
    pub tag: String,
    pub device_id: String,
    pub porta: u16,
    pub interfaces: Vec<String>,
    pub aviso: Option<String>,
}

/// Patch parcial de configuração de rede (`PATCH /api/rede/config`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct AtualizarConfigRede {
    pub porta: Option<u16>,
    pub interfaces: Option<Vec<String>>,
    pub descoberta_lan: Option<bool>,
    pub controle_remoto_bloqueado: Option<bool>,
}

/// Dados exibidos pelo dispositivo confiável **uma única vez** na resposta de `POST /api/rede/pareamento/iniciar`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DadosPareamentoUi {
    pub codigo_curto: String,
    pub qr_payload: String,
    pub qr_svg: String,
    pub fingerprint_sha256: String,
    pub enderecos: Vec<String>,
    pub expira_em: i64,
    pub tentativas_restantes: u8,
    pub papel_autorizado: PapelDispositivo,
    #[serde(rename = "bancadas_autorizadas")]
    pub workspaces_autorizados: Vec<String>,
}

/// Requisição para entrar em uma Rede Pessoal existente (via QR Code ou código curto PAKE).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ReqEntrarRede {
    pub qr_payload: Option<String>,
    pub endereco: Option<String>,
    pub codigo_curto: Option<String>,
    pub papel: Option<PapelDispositivo>,
    pub nome_dispositivo: Option<String>,
    #[serde(default)]
    pub interfaces: Option<Vec<String>>,
    #[serde(default)]
    pub porta: Option<u16>,
    /// Quando `Some(true)`, inicia a entrada com `bancadas_sincronizadas = Some(vec![])`
    /// (opt-in por bancada: não cria pastas nem baixa bancadas automaticamente).
    #[serde(default)]
    pub modo_seletivo: Option<bool>,
}

/// Resultado da entrada concluída na rede no dispositivo novo.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultadoEntradaConcluida {
    pub dono_id: String,
    pub nick: String,
    pub tag: String,
    pub device_id: String,
    #[serde(rename = "conflitos_bancada")]
    pub conflitos_workspace: Vec<ConflitoWorkspace>,
    #[serde(default)]
    pub aviso: Option<String>,
}

/// Resposta de `entrar_na_rede` (QR aguarda aprovação humana no servidor e conclui; PAKE retorna SAS).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResultadoEntrarRede {
    AguardandoSas {
        sessao_id: String,
        sas: String,
        papel: PapelDispositivo,
    },
    Concluido {
        dono_id: String,
        nick: String,
        tag: String,
        device_id: String,
        #[serde(rename = "conflitos_bancada")]
        conflitos_workspace: Vec<ConflitoWorkspace>,
        #[serde(default)]
        aviso: Option<String>,
    },
}

/// Resposta de confirmação/rejeição do SAS ou aprovação QR.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultadoConfirmarSas {
    pub sessao_id: String,
    pub aceito: bool,
    pub lado: String,
}

/// Resultado da resolução explícita de conflito de bancada pós-pareamento.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultadoResolverConflito {
    #[serde(rename = "bancada_id")]
    pub workspace_id: String,
    pub escolha: String,
    #[serde(rename = "nome_bancada")]
    pub nome_workspace: String,
    pub caminho_rede: String,
    pub caminho_arquivado: Option<String>,
}

/// Lista somente dos nomes de segredos do cofre local de uma bancada (nunca valores).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SegredosParaTrocar {
    #[serde(rename = "bancada")]
    pub workspace: String,
    #[serde(rename = "bancada_id")]
    pub workspace_id: Option<String>,
    pub nomes: Vec<String>,
}

/// Resposta de revogação de dispositivo com rotação obrigatória de chaves.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ResultadoRevogacao {
    pub device_id: String,
    pub device_pub_hex: String,
    pub revogados_em_cascata: Vec<String>,
    pub novas_versoes: BTreeMap<String, u32>,
    pub segredos_para_trocar: Vec<SegredosParaTrocar>,
}

/// Quadros de controle JSON trafegados sobre o canal `Urgente` após a autenticação mTLS (B1 + B2).
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum MensagemControleRede {
    RenovarPedido { atestado: AtestadoVigencia },
    RenovarResposta { atestado: AtestadoVigencia },
    SincronizarLog { eventos: Vec<EventoLogDispositivos> },
    ErroControle { mensagem: String },
}

/// Envelope unificado de quadros JSON trafegados sobre o `canal_urgente` (controle B1/B2 + P1 + RPC).
///
/// As tags `tipo` de [`MensagemControleRede`], [`MensagemP1`] e [`MensagemRpc`] são completamente disjuntas.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum QuadroUrgente {
    Controle(MensagemControleRede),
    P1(MensagemP1),
    Rpc(MensagemRpc),
}

enum SinalSyncLocal {
    Workspace {
        alvo: String,
        excluir_par: Option<[u8; 32]>,
    },
    WatermarksWorkspace(String),
    Catalogo {
        publicar_novas: bool,
        excluir_par: Option<[u8; 32]>,
    },
    Cofre {
        alvo: String,
        excluir_par: Option<[u8; 32]>,
    },
    /// O chat tem ops novas (`None`: todos os canais).
    Chat {
        canal_uuid: Option<String>,
        excluir_par: Option<[u8; 32]>,
    },
}

/// Metadados de uma conexão de saída registrada no gerente via `conectar_e_registrar_par`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoConexaoPar {
    pub par_pub: [u8; 32],
    pub canal: CanalTransporte,
    pub k_rede_versao_negociada: u32,
    pub somente_renovacao: bool,
}

/// Payload estruturado trafegado em `PacoteBoasVindas.payload_extra` durante o pareamento.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct PayloadExtraBoasVindas {
    identidade: IdentidadeRede,
    log_eventos: Vec<EventoLogDispositivos>,
    #[serde(rename = "bancadas")]
    workspaces: Vec<WorkspaceCatalogo>,
    #[serde(default)]
    atestados: Vec<AtestadoVigencia>,
    /// `device_id` de cada computador `Par` → endereços conhecidos (Multi-PC do Companion).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pares_enderecos: BTreeMap<String, Vec<String>>,
}

// ---------- ValidadorCatalogo ----------

/// Implementação de [`ValidadorConexao`] respaldada pelo `catalogo_dono.db` local.
///
/// Valida cada par na conexão `ALPN atelier-sync/1` contra o [`EstadoConfianca`] vigente
/// (incluindo suspensões por fork persistidas em `suspensoes_dispositivos` — A4/B2 — e vigência
/// operacional ativa da testemunha — A6), permitindo no canal `Urgente` o modo restrito
/// `SomenteRenovacao` exclusivamente para `companion`/`librarian` vencido quando este nó for
/// `admin` ativo vigente (B1), e emite `sinal_atencao` se um dispositivo revogado ou suspenso tentar operar.
#[derive(Clone)]
pub struct ValidadorCatalogo {
    caminho_catalogo: PathBuf,
    tela: Option<broadcast::Sender<Value>>,
    tela_texto: Option<broadcast::Sender<String>>,
    proprio_pub: Option<[u8; 32]>,
}

impl ValidadorCatalogo {
    pub fn novo(
        caminho_catalogo: PathBuf,
        tela: Option<broadcast::Sender<Value>>,
        tela_texto: Option<broadcast::Sender<String>>,
    ) -> Self {
        Self {
            caminho_catalogo,
            tela,
            tela_texto,
            proprio_pub: None,
        }
    }

    pub fn com_proprio_pub(mut self, proprio_pub: [u8; 32]) -> Self {
        self.proprio_pub = Some(proprio_pub);
        self
    }

    fn emitir_sinal_atencao(&self, device_pub: &[u8; 32], motivo: &str) {
        let ev = json!({
            "acao": "rede",
            "evento": "sinal_atencao",
            "device_pub_hex": hex_minusculo(device_pub),
            "motivo": motivo,
        });
        if let Some(tx) = &self.tela {
            let _ = tx.send(ev.clone());
        }
        if let Some(tx) = &self.tela_texto {
            let _ = tx.send(ev.to_string());
        }
    }

    fn validar_com_modo(
        &self,
        device_pub: &[u8; 32],
        atestado: &AtestadoVigencia,
        permitir_somente_renovacao: bool,
    ) -> ResRede<ModoValidacaoPar> {
        let catalogo = CatalogoDono::abrir(&self.caminho_catalogo)?;
        let identidade = catalogo.obter_identidade()?.ok_or_else(|| {
            ErroRede::NaoAutorizado("identidade de rede ausente no catálogo local".into())
        })?;
        let estado = catalogo.reconstruir_estado_atual()?;

        // A4/B2: Checagem explícita de suspensão persistida por fork.
        if catalogo.esta_suspenso(device_pub)? {
            let motivo = "dispositivo suspenso por conflito/fork no log; exige ArbitrarRaiz";
            self.emitir_sinal_atencao(device_pub, motivo);
            return Err(ErroRede::ConflitoLog(motivo.into()));
        }

        if let Some(sinal) = estado.sinal_atencao_dispositivo(device_pub) {
            self.emitir_sinal_atencao(&sinal.device_pub, &sinal.motivo);
            if estado.revogados.contains(device_pub) {
                return Err(ErroRede::DispositivoRevogado(sinal.motivo));
            }
            return Err(ErroRede::ConflitoLog(sinal.motivo));
        }
        if let Some(sinal) = estado.sinal_atencao_atestado(atestado) {
            self.emitir_sinal_atencao(&sinal.device_pub, &sinal.motivo);
            return Err(ErroRede::DispositivoRevogado(sinal.motivo));
        }

        if atestado.dono_id != identidade.dono_id {
            return Err(ErroRede::VigenciaInvalida(format!(
                "dono_id divergente no atestado: esperado '{}', recebido '{}'",
                identidade.dono_id, atestado.dono_id
            )));
        }

        let agora = agora_unix_secs();
        let atestados_ativos = carregar_atestados_ativos(&catalogo)?;

        // A6: Valida o atestado exigindo também vigência ativa da testemunha (não-raiz).
        match verificar_atestado_com_testemunhas(atestado, &estado, &atestados_ativos, agora) {
            Ok(()) => Ok(ModoValidacaoPar::Completo),
            Err(err) => {
                // B1: Exceção estrita no canal Urgente: `admin` ativo vigente aceita
                // `companion` ou `librarian` vencido (ativo e não revogado/suspenso no log)
                // em modo restrito `SomenteRenovacao` — NUNCA aceita `par` vencido!
                if permitir_somente_renovacao
                    && atestado.expira_em <= agora
                    && let Some(proprio_pub) = self.proprio_pub
                    && let Some(at_proprio) = atestados_ativos.get(&proprio_pub)
                    && verificar_atestado(
                        at_proprio,
                        &estado,
                        &identidade.dono_id,
                        &identidade.raiz_pub,
                        agora,
                    )
                    .is_ok()
                    && pode_admin_renovar_vencido(&proprio_pub, atestado, &estado)
                {
                    return Ok(ModoValidacaoPar::SomenteRenovacao);
                }
                Err(err)
            }
        }
    }
}

impl ValidadorConexao for ValidadorCatalogo {
    fn validar_par(&self, device_pub: &[u8; 32], atestado: &AtestadoVigencia) -> ResRede<()> {
        self.validar_com_modo(device_pub, atestado, false).map(|_| ())
    }

    fn validar_par_no_canal(
        &self,
        device_pub: &[u8; 32],
        atestado: &AtestadoVigencia,
        canal: CanalTransporte,
    ) -> ResRede<ModoValidacaoPar> {
        let permitir_renov = canal == CanalTransporte::Urgente;
        self.validar_com_modo(device_pub, atestado, permitir_renov)
    }
}

// ---------- Estruturas internas do runtime de rede ----------

struct ContextoMandatarioConversa {
    workspace_id: String,
    conversa_uuid: String,
    raiz_id: i64,
    linha: crate::conversa::banco::Linha,
    raiz: crate::conversa::banco::Linha,
    local_device_id: String,
    mandatario_device_id: String,
    mandatario_geracao: i64,
    mandatario_pub: Option<[u8; 32]>,
    mandatario_nome: Option<String>,
    mandatario_online: bool,
    eh_local: bool,
    inbox_workspace: u64,
}

fn cwd_efetivo_ou_origem(
    linha: &crate::conversa::banco::Linha,
    raiz: &crate::conversa::banco::Linha,
) -> Option<String> {
    linha
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            linha
                .estado
                .get("cwd_origem")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            raiz.cwd
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            raiz.estado
                .get("cwd_origem")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(String::from)
}

struct ConexaoAtiva {
    id: u64,
    canal: CanalTransporte,
    papel: PapelDispositivo,
    rota: String,
    peer_addr: SocketAddr,
    eh_cliente: bool,
    conectado_em: Instant,
    somente_renovacao: bool,
    tx_enviar: mpsc::Sender<Vec<u8>>,
    derrubar_tx: watch::Sender<bool>,
    handle: JoinHandle<()>,
}

struct SessaoAprovacaoPendente {
    lado: &'static str,
    metodo: String,
    sas: Option<String>,
    candidato_nome: String,
    candidato_os: String,
    papel: PapelDispositivo,
    origem_ip: Option<String>,
    tx_confirmacao: Option<oneshot::Sender<bool>>,
    expira_em: i64,
}

#[derive(Clone, Debug)]
struct InfoJanelaAberta {
    expira_em: i64,
    papel_autorizado: PapelDispositivo,
}

struct DelegacaoEmitida {
    device_pub_hex: String,
}

struct EntradaPersistida {
    identidade: IdentidadeRede,
    device_id: String,
    proprio_pub: [u8; 32],
    servidor_pub: Option<[u8; 32]>,
    estado_conf: EstadoConfianca,
    enderecos_pares: Vec<String>,
    conflitos: Vec<ConflitoWorkspace>,
}

/// TTL máximo (15 minutos) para exibição do último Handoff de tela recebido.
const TTL_HANDOFF_TELA: Duration = Duration::from_secs(900);

/// Janela de graça padrão (15s, igual ao heartbeat) antes de assumir offline quando o estado
/// do par ainda é incerto (não confirmado via `par_offline`).
const JANELA_GRACA_OFFLINE_PADRAO: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum AlvoAssinaturaRpc {
    Conversa(String),
    Terminal(String),
}

type ChaveAssinaturaRpc = ([u8; 32], String, AlvoAssinaturaRpc);
type MapaAssinaturasRpc = Arc<Mutex<HashMap<ChaveAssinaturaRpc, (u64, AbortHandle)>>>;

struct CancelamentoIngresso {
    gerente: Arc<RedeGerente>,
    tarefa_id: u64,
    cancelado: Arc<AtomicBool>,
}

impl Drop for CancelamentoIngresso {
    fn drop(&mut self) {
        self.cancelado.store(true, Ordering::SeqCst);
        self.gerente
            .cancelamentos_ingresso
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.tarefa_id);
    }
}

struct RuntimeAtivo {
    gerente_weak: Weak<RedeGerente>,
    cert: CertificadoAnonimo,
    enderecos_ouvintes: Vec<SocketAddr>,
    identidade_ativa: Arc<RwLock<IdentidadeTransporte>>,
    parar_ouvintes_tx: watch::Sender<bool>,
    tarefas_ouvintes: Vec<JoinHandle<()>>,
    descoberta: Option<ServicoDescoberta>,
    tarefa_descoberta: Option<JoinHandle<()>>,
    tarefa_reconexao: Option<JoinHandle<()>>,
    tarefa_renovacao: Option<JoinHandle<()>>,
    tarefa_sync_push: Option<JoinHandle<()>>,
    tarefa_estado_rede: Option<JoinHandle<()>>,
    tarefa_carga_bombeamento: Option<JoinHandle<()>>,
    watcher: Option<WatcherWorkspaces>,
    assinaturas_rpc: MapaAssinaturasRpc,
}

impl Drop for RuntimeAtivo {
    fn drop(&mut self) {
        let _ = self.parar_ouvintes_tx.send(true);
        if let Some(h) = self.tarefa_descoberta.take() {
            h.abort();
        }
        if let Some(h) = self.tarefa_reconexao.take() {
            h.abort();
        }
        self.watcher.take();
        let mut mapa = self
            .assinaturas_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (_, (_, h)) in mapa.drain() {
            h.abort();
        }
    }
}

/// Snapshot em RAM de chaves, confiança, suspensões e autorização por par para o `canal_carga` (M6).
/// Evita abrir `catalogo_dono.db`, reconstruir o log e consultar o chaveiro do SO a cada chunk de 512 KiB;
/// invalidado imediatamente em toda mutação de catálogo, chaves, delegação, revogação, rotação ou suspensão.
pub(super) struct CacheSegurancaCarga {
    pub(super) estado_confianca: EstadoConfianca,
    pub(super) anel: AnelChavesRede,
    pub(super) suspensos: HashSet<[u8; 32]>,
    pub(super) workspaces_autorizados: HashMap<[u8; 32], HashSet<String>>,
    pub(super) versoes_workspace: HashMap<String, u32>,
}

/// Limite de entradas nos mapas de throttle de eventos WS para evitar crescimento ilimitado.
const TETO_MAPA_WS_PROGRESSO: usize = 256;
const TETO_MAPA_WS_MUDOU_CARGA: usize = 128;
const TTL_MAPA_WS_THROTTLE: Duration = Duration::from_secs(60);

/// Insere `chave` em um mapa de throttle removendo entradas expiradas (e a mais antiga se ainda
/// estiver no teto) para manter uso de memória limitado.
fn inserir_throttle_com_teto<K: Eq + std::hash::Hash + Clone>(
    mapa: &mut HashMap<K, Instant>,
    chave: K,
    agora: Instant,
    teto: usize,
    ttl: Duration,
) {
    if !mapa.contains_key(&chave) && mapa.len() >= teto {
        mapa.retain(|_, t| agora.saturating_duration_since(*t) < ttl);
        while mapa.len() >= teto {
            let Some(mais_antiga) = mapa
                .iter()
                .min_by_key(|(_, t)| *t)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            mapa.remove(&mais_antiga);
        }
    }
    mapa.insert(chave, agora);
}

/// Decide se um lote P1 remoto deve disparar `{"acao": "mudou"}` na UI.
/// Lotes exclusivamente de conversa/tarefa não alteram `dominio_versao` nem geram conflito de
/// domínio/arquivo, evitando recargas desnecessárias da tela durante sync de chat.
fn deve_emitir_mudou_lote_p1(
    versao_dominio_antes: i64,
    versao_dominio_depois: i64,
    res: &ResultadoAplicacaoLote,
) -> bool {
    if res.aplicadas == 0 && res.conflitos_salvos == 0 {
        return false;
    }
    let dominio_mudou = versao_dominio_antes == 0
        || versao_dominio_depois == 0
        || versao_dominio_depois != versao_dominio_antes;
    let conflito_ou_arquivo = res.conflitos_salvos > 0
        || res.arquivos_conflito_salvos > 0
        || res.acoes_disco_aplicadas > 0
        || !res.backups_conflito_salvos.is_empty()
        || !res.arquivos_remotos_novos.is_empty()
        || !res.arquivos_removidos.is_empty();
    dominio_mudou || conflito_ou_arquivo
}

/// Gerenciador principal da Rede Pessoal do Atelier.
///
/// Nasce 100% passivo (zero socket TCP/UDP, zero task em background, zero arquivo criado).
pub struct RedeGerente {
    pub(super) pasta_atelier: PathBuf,
    pub(super) chaveiro: Arc<dyn CofreChavesRede>,
    pub(super) cfg: Arc<RwLock<Config>>,
    estado_cfg: RwLock<(Arc<RwLock<Config>>, PathBuf)>,
    tela: broadcast::Sender<Value>,
    tela_texto: Option<broadcast::Sender<String>>,
    permitir_loopback_teste: bool,
    intervalo_renovacao: Duration,
    janela_graca_offline: Duration,
    token_sessao_janela: Zeroizing<String>,

    janela: JanelaPareamento,
    info_janela: Mutex<Option<InfoJanelaAberta>>,
    sessoes_sas: Mutex<HashMap<String, SessaoAprovacaoPendente>>,
    resultados_entrada: Mutex<HashMap<String, oneshot::Receiver<ResRede<ResultadoEntradaConcluida>>>>,
    tarefas_pareamento: Mutex<HashMap<u64, AbortHandle>>,
    delegacoes_aguardando_ack: Mutex<HashMap<u64, String>>,
    pareamento_cancelado: Mutex<Arc<AtomicBool>>,
    cancelamentos_ingresso: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    barreira_emissao_delegacao: Mutex<()>,
    prox_pair_id: AtomicU64,
    tarefas_handshake: Mutex<HashMap<u64, AbortHandle>>,
    prox_hs_id: AtomicU64,
    /// Limite de taxa por IP e pedido pendente único do ingresso direto (Nome/IP).
    ingresso_direto: ControladorIngressoDireto,
    /// Acorda a tarefa que empurra `companion_estado_rede` aos celulares conectados.
    estado_rede_notify: Notify,
    /// Último tema empurrado (a tarefa compara a cada segundo; `None` = ainda não lido).
    ultimo_tema_empurrado: Mutex<Option<String>>,

    ouvintes_lock: tokio::sync::Mutex<()>,
    runtime: tokio::sync::Mutex<Option<RuntimeAtivo>>,
    /// Espelho síncrono de `runtime.is_some()` (leitura sem await em `estado_atual`).
    runtime_ativo_flag: AtomicBool,
    erro_inicializacao: Mutex<Option<String>>,
    enderecos_cache: RwLock<Vec<SocketAddr>>,
    proprio_pub_cache: RwLock<Option<[u8; 32]>>,
    reconexao_reset_notify: Arc<Notify>,
    reconexao_automatica: bool,
    conexoes: Arc<Mutex<HashMap<[u8; 32], Vec<ConexaoAtiva>>>>,
    prox_conn_id: AtomicU64,
    ultimo_contato_par: Mutex<HashMap<[u8; 32], Instant>>,
    pares_offline_confirmados: Mutex<HashSet<[u8; 32]>>,

    fronteira_p1: Mutex<RastreadorFronteiraP1>,
    ultimo_seq_em_voo: Mutex<HashMap<([u8; 32], String), i64>>,
    watermarks_pedidos_em_aberto: Mutex<HashSet<([u8; 32], String)>>,
    cofre_seq_em_voo: Mutex<HashMap<([u8; 32], String), i64>>,
    cofre_watermarks_pedidos_em_aberto: Mutex<HashSet<([u8; 32], String)>>,
    workspaces_por_par: Mutex<HashMap<[u8; 32], Vec<String>>>,
    /// ALTO 1.3: pares que anunciaram `suporta_sync_chat = true` no último `CatalogoSync`
    /// (pares v0.5.3 nunca entram). Limpo na desconexão do par.
    pares_com_sync_chat: Mutex<HashSet<[u8; 32]>>,
    /// Estado de runtime do sync de chat (`sync_chat.rs`). Lock curto: nunca ao entrar no banco do chat.
    pub(super) sync_chat: Mutex<EstadoSyncChatRuntime>,
    /// Serializa a criação de `K_canal_v1` local (evita duas `v = 1` do mesmo canal no mesmo nó).
    barreira_canais: Mutex<()>,
    sujas_tx: Mutex<Option<mpsc::UnboundedSender<SinalSyncLocal>>>,
    assinaturas_rpc: MapaAssinaturasRpc,
    /// Estado dos RPCs do Companion (entradas opacas, transferências, sinais de atenção, chaves P-256).
    pub(super) companion: EstadoCompanion,
    /// Portal Remoto de Tela/Janela (#150): sessões de hospedeiro no `CANAL_TELA` e pontes de cliente.
    portal_tela: Arc<ServidorTela>,
    /// Detector genérico de janelas/espera (#150, Fatia 2): config local e supervisão nativa sob demanda.
    config_detector_tela: RwLock<ConfigDetectorTela>,
    detector_tela_cfg_tx: watch::Sender<ConfigDetectorTela>,
    detector_nativo_tela: Mutex<Option<DetectorNativoTela>>,
    turno_ativo_detector: Arc<AtomicBool>,
    prox_sub_id: AtomicU64,
    rpcs_cmd_pendentes: Mutex<HashMap<String, ([u8; 32], oneshot::Sender<ConversaCmdResp>)>>,
    bastoes_pendentes: Mutex<HashMap<String, ([u8; 32], oneshot::Sender<ConversaBastaoCeder>)>>,
    anexos_pendentes: Mutex<HashMap<String, ([u8; 32], oneshot::Sender<ConversaAnexoResp>)>>,
    ultimo_handoff_recebido: Mutex<Option<(Instant, HandoffTelaInfo)>>,

    pub(super) fila_carga: Mutex<FilaCarga>,
    pub(super) librarian_carga_lock: tokio::sync::Mutex<()>,
    carga_acordar: Arc<Notify>,
    hidratacao_notify: Arc<Notify>,
    enderecos_escuta_par: Mutex<HashMap<[u8; 32], SocketAddr>>,
    canais_carga_conectando: Mutex<HashSet<[u8; 32]>>,
    ultimo_ws_progresso_arquivo: Mutex<HashMap<(String, String, &'static str), Instant>>,
    ultimo_ws_mudou_carga: Mutex<HashMap<String, Instant>>,
    cache_seguranca_carga: RwLock<Option<Arc<CacheSegurancaCarga>>>,
    geracao_cache_seguranca: AtomicU64,

    pub(super) supressao_eco: Arc<MapaSupressaoEco>,
    watcher_debounce: Duration,
    watcher_habilitado: bool,
    /// Só em testes: trata todo par como se fosse v0.5.3 (nunca anuncia `suporta_sync_chat`).
    ignorar_suporte_sync_chat_teste: bool,
    watcher_controle: Mutex<Option<ControleWatcher>>,

    filtro_descoberta: Arc<Mutex<FiltroAntiReplay>>,
    cache_diagnostico_chaveiro: Mutex<Option<(Instant, bool, Option<String>)>>,
    /// Single-flight da sonda do chaveiro: só uma thread fala com o Secret Service por vez.
    voo_diagnostico_chaveiro: Mutex<()>,
    /// Cache curto de `GET /api/rede/estado`: `(geração_no_início_do_cálculo, instante, estado)`.
    /// O `Mutex` é mantido durante o cálculo (single-flight): consultas simultâneas esperam e
    /// reaproveitam o mesmo resultado em vez de recalcular N vezes.
    cache_estado_ui: Mutex<Option<(u64, Instant, EstadoRedeUi)>>,
    /// Geração do estado da UI; qualquer mutação/evento estrutural a incrementa (invalida o cache).
    geracao_estado_ui: AtomicU64,
}

impl RedeGerente {
    /// Construtor injetável (para testes com `ChaveiroMemoria`/`ChaveiroIndisponivelSimulado` e produção).
    ///
    /// Não abre portas, não cria arquivos e não inicia tasks.
    pub fn novo(
        pasta_atelier: PathBuf,
        chaveiro: Arc<dyn CofreChavesRede>,
        cfg: Arc<RwLock<Config>>,
        tela: broadcast::Sender<Value>,
    ) -> Self {
        let mut token_bytes = [0u8; 32];
        if getrandom::getrandom(&mut token_bytes).is_err() {
            // Fallback improvável: mistura UUIDs v4 para nunca ficar zerado.
            let u1 = Uuid::new_v4();
            let u2 = Uuid::new_v4();
            token_bytes[..16].copy_from_slice(u1.as_bytes());
            token_bytes[16..].copy_from_slice(u2.as_bytes());
        }
        let token_sessao_janela = Zeroizing::new(hex_minusculo(&token_bytes));

        let caminho_cfg_padrao = pasta_atelier.join(ARQUIVO_CONFIG);
        let estado_cfg = RwLock::new((Arc::clone(&cfg), caminho_cfg_padrao));
        let companion = EstadoCompanion::novo(&pasta_atelier);
        let portal_tela = Arc::new(ServidorTela::novo(&pasta_atelier, Arc::clone(&chaveiro)));
        let cfg_detector = tela_detector::carregar_config(&pasta_atelier);
        let (detector_tela_cfg_tx, _) = watch::channel(cfg_detector.clone());

        Self {
            pasta_atelier,
            chaveiro,
            cfg,
            estado_cfg,
            tela,
            tela_texto: None,
            permitir_loopback_teste: false,
            intervalo_renovacao: INTERVALO_RENOVACAO_PADRAO,
            janela_graca_offline: JANELA_GRACA_OFFLINE_PADRAO,
            token_sessao_janela,
            janela: JanelaPareamento::nova_fechada(),
            info_janela: Mutex::new(None),
            sessoes_sas: Mutex::new(HashMap::new()),
            resultados_entrada: Mutex::new(HashMap::new()),
            tarefas_pareamento: Mutex::new(HashMap::new()),
            delegacoes_aguardando_ack: Mutex::new(HashMap::new()),
            pareamento_cancelado: Mutex::new(Arc::new(AtomicBool::new(false))),
            cancelamentos_ingresso: Mutex::new(HashMap::new()),
            barreira_emissao_delegacao: Mutex::new(()),
            prox_pair_id: AtomicU64::new(1),
            ingresso_direto: ControladorIngressoDireto::default(),
            estado_rede_notify: Notify::new(),
            ultimo_tema_empurrado: Mutex::new(None),
            tarefas_handshake: Mutex::new(HashMap::new()),
            prox_hs_id: AtomicU64::new(1),
            ouvintes_lock: tokio::sync::Mutex::new(()),
            runtime: tokio::sync::Mutex::new(None),
            runtime_ativo_flag: AtomicBool::new(false),
            erro_inicializacao: Mutex::new(None),
            enderecos_cache: RwLock::new(Vec::new()),
            proprio_pub_cache: RwLock::new(None),
            reconexao_reset_notify: Arc::new(Notify::new()),
            reconexao_automatica: true,
            conexoes: Arc::new(Mutex::new(HashMap::new())),
            prox_conn_id: AtomicU64::new(1),
            ultimo_contato_par: Mutex::new(HashMap::new()),
            pares_offline_confirmados: Mutex::new(HashSet::new()),
            fronteira_p1: Mutex::new(RastreadorFronteiraP1::novo()),
            ultimo_seq_em_voo: Mutex::new(HashMap::new()),
            watermarks_pedidos_em_aberto: Mutex::new(HashSet::new()),
            cofre_seq_em_voo: Mutex::new(HashMap::new()),
            cofre_watermarks_pedidos_em_aberto: Mutex::new(HashSet::new()),
            workspaces_por_par: Mutex::new(HashMap::new()),
            pares_com_sync_chat: Mutex::new(HashSet::new()),
            sync_chat: Mutex::new(EstadoSyncChatRuntime::novo()),
            barreira_canais: Mutex::new(()),
            sujas_tx: Mutex::new(None),
            assinaturas_rpc: Arc::new(Mutex::new(HashMap::new())),
            companion,
            portal_tela,
            config_detector_tela: RwLock::new(cfg_detector),
            detector_tela_cfg_tx,
            detector_nativo_tela: Mutex::new(None),
            turno_ativo_detector: Arc::new(AtomicBool::new(false)),
            prox_sub_id: AtomicU64::new(1),
            rpcs_cmd_pendentes: Mutex::new(HashMap::new()),
            bastoes_pendentes: Mutex::new(HashMap::new()),
            anexos_pendentes: Mutex::new(HashMap::new()),
            ultimo_handoff_recebido: Mutex::new(None),
            fila_carga: Mutex::new(FilaCarga::nova()),
            librarian_carga_lock: tokio::sync::Mutex::new(()),
            carga_acordar: Arc::new(Notify::new()),
            hidratacao_notify: Arc::new(Notify::new()),
            enderecos_escuta_par: Mutex::new(HashMap::new()),
            canais_carga_conectando: Mutex::new(HashSet::new()),
            ultimo_ws_progresso_arquivo: Mutex::new(HashMap::new()),
            ultimo_ws_mudou_carga: Mutex::new(HashMap::new()),
            cache_seguranca_carga: RwLock::new(None),
            geracao_cache_seguranca: AtomicU64::new(0),
            supressao_eco: Arc::new(MapaSupressaoEco::default()),
            watcher_debounce: DEBOUNCE_WATCHER_PADRAO,
            watcher_habilitado: true,
            ignorar_suporte_sync_chat_teste: false,
            watcher_controle: Mutex::new(None),
            filtro_descoberta: Arc::new(Mutex::new(FiltroAntiReplay::default())),
            cache_diagnostico_chaveiro: Mutex::new(None),
            voo_diagnostico_chaveiro: Mutex::new(()),
            cache_estado_ui: Mutex::new(None),
            geracao_estado_ui: AtomicU64::new(1),
        }
    }

    /// Construtor de produção usando exclusivamente o chaveiro nativo do SO (`ChaveiroNativo`).
    pub fn nativo(
        pasta_atelier: PathBuf,
        cfg: Arc<RwLock<Config>>,
        tela: broadcast::Sender<Value>,
    ) -> Self {
        Self::novo(pasta_atelier, Arc::new(ChaveiroNativo::novo()), cfg, tela)
    }

    /// Token CSPRNG efêmero da sessão (64 chars hex) exigido no header `x-atelier-rede-token`
    /// em todas as rotas mutantes `/api/rede/*`.
    pub fn token_sessao_janela(&self) -> &str {
        self.token_sessao_janela.as_str()
    }

    /// Encaminha os eventos de rede também para o canal JSON-string do WebSocket `/api/tela/eventos`.
    pub fn com_tela_texto(mut self, tx: broadcast::Sender<String>) -> Self {
        self.tela_texto = Some(tx);
        self
    }

    /// Habilita bind explícito em loopback (`127.0.0.1` / `::1`) e porta `0` exclusivamente para testes.
    pub fn com_loopback_teste(mut self, permitir: bool) -> Self {
        self.permitir_loopback_teste = permitir;
        self
    }

    /// Configura o intervalo do timer periódico de autorrenovação de vigência (para testes).
    pub fn com_intervalo_renovacao_teste(mut self, intervalo: Duration) -> Self {
        self.intervalo_renovacao = intervalo;
        self
    }

    /// Configura o tempo de debounce do watcher de arquivos (para testes).
    pub fn com_watcher_debounce_teste(mut self, debounce: Duration) -> Self {
        self.watcher_debounce = debounce;
        self
    }

    /// Faz este nó tratar os pares como v0.5.3, sem sync de chat (exclusivo para testes de retrocompatibilidade).
    #[doc(hidden)]
    pub fn com_pares_sem_sync_chat_teste(mut self, sem_suporte: bool) -> Self {
        self.ignorar_suporte_sync_chat_teste = sem_suporte;
        self
    }

    /// Habilita ou desabilita o watcher automático de arquivos (para testes).
    pub fn com_watcher_habilitado_teste(mut self, habilitado: bool) -> Self {
        self.watcher_habilitado = habilitado;
        self
    }

    /// Troca o backend de captura/entrada do Portal de Tela (o `Simulado` nos testes).
    pub fn com_backend_tela_teste(self, fabrica: Arc<dyn FabricaBackendTela>) -> Self {
        self.portal_tela.definir_fabrica(fabrica);
        self
    }

    /// Troca o motor do ditado silencioso do Companion por um falso (testes: sem o modelo nativo de 1,4 GB).
    #[doc(hidden)]
    pub fn usar_motor_ditado_teste(&self, motor: Arc<dyn crate::ditado::MotorDitado>) {
        self.definir_motor_ditado(motor);
    }

    /// Encurta os tempos de decaimento/ociosidade do Portal de Tela (testes).
    pub fn com_tempos_tela_teste(self, tempos: TemposTela) -> Self {
        self.portal_tela.definir_tempos(tempos);
        self
    }

    /// Portal Remoto de Tela/Janela (#150) desta instância.
    pub fn portal_tela(&self) -> &Arc<ServidorTela> {
        &self.portal_tela
    }

    /// Habilita ou desabilita o discador automático de reconexão P2P (exclusivo para testes de partição).
    pub fn com_reconexao_automatica_teste(mut self, habilitada: bool) -> Self {
        self.reconexao_automatica = habilitada;
        self
    }

    /// Acesso ao mapa de supressão de eco (usado em diagnóstico e testes).
    pub fn supressao_eco(&self) -> &Arc<MapaSupressaoEco> {
        &self.supressao_eco
    }

    /// Indica se a Rede Pessoal está no estado `"ativa"`.
    pub fn esta_ativa(&self) -> bool {
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        cfg.preferencias.rede.estado == "ativa"
    }

    /// Consulta `(bytes_baixados, progresso_pct, par_online)` atuais de um arquivo na fila de carga.
    pub fn progresso_hidratacao(&self, workspace_id: &str, arquivo_uuid: &str) -> (u64, u8, bool) {
        let (bytes_baixados, progresso_pct) = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .progresso_tarefa(workspace_id, arquivo_uuid)
            .map(|(b, _, p)| (b, p))
            .unwrap_or((0, 0));
        (bytes_baixados, progresso_pct, self.tem_par_online_para_carga())
    }

    /// Verifica se `bancada_id` está habilitada para sincronizar localmente nesta máquina.
    ///
    /// - Se estiver em `bancadas_ocultas`: sempre `false`.
    /// - Se `bancadas_sincronizadas` for `None`: modo legado/compatibilidade (`true`).
    /// - Se `bancadas_sincronizadas` for `Some(ids)`: `true` somente se `bancada_id` constar em `ids`.
    pub fn workspace_habilitado_localmente(&self, workspace_id: &str) -> bool {
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        workspace_habilitado_em_config(&cfg.preferencias.rede, workspace_id)
    }

    fn listar_workspaces_para_watcher(&self) -> Vec<WorkspaceVigiada> {
        let (workspaces_cfg, cfg_rede) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (cfg.workspaces.clone(), cfg.preferencias.rede.clone())
        };
        workspaces_cfg
            .into_iter()
            .filter_map(|b| {
                if eh_workspace_somente_local(&b.caminho) {
                    return None;
                }
                let bid = ler_workspace_id_existente(&b.caminho)?;
                if !workspace_habilitado_em_config(&cfg_rede, &bid) {
                    return None;
                }
                Some(WorkspaceVigiada {
                    workspace_id: bid,
                    pasta: PathBuf::from(b.caminho),
                })
            })
            .collect()
    }

    fn sincronizar_workspaces_watcher(&self) {
        let ctrl = self
            .watcher_controle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(c) = ctrl {
            c.atualizar_workspaces(self.listar_workspaces_para_watcher());
        }
    }

    /// Liga o `Estado.cfg` compartilhado e o caminho exato de `config.toml` ao `RedeGerente`
    /// (usado em `api.rs` na subida e em testes isolados sem tocar `~/atelier/config.toml`).
    pub fn configurar_estado_cfg(&self, cfg: Arc<RwLock<Config>>, caminho_config: PathBuf) {
        {
            let mut guard = self.estado_cfg.write().unwrap_or_else(|e| e.into_inner());
            *guard = (cfg, caminho_config);
        }
        let estado_ativo = {
            let (cfg_arc, _) = self.estado_cfg_atual();
            cfg_arc
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .preferencias
                .rede
                .estado
                == "ativa"
        };
        if estado_ativo {
            let _ = self.semear_preferencias_globais_se_vazia();
        }
    }

    pub(super) fn estado_cfg_atual(&self) -> (Arc<RwLock<Config>>, PathBuf) {
        self.estado_cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Caminho do `catalogo_dono.db` desta instância.
    /// Rota da conexão `Urgente` ativa com o par (usada pelo `companion_hello`).
    pub(super) fn rota_conexao_urgente(&self, par_pub: &[u8; 32]) -> Option<String> {
        let conns = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        conns
            .get(par_pub)
            .and_then(|l| l.iter().find(|c| !c.somente_renovacao).map(|c| c.rota.clone()))
    }

    /// Pares com papel `Companion` que têm alguma conexão ativa (kill-switch derruba o que eles têm aberto).
    pub(super) fn pares_companion_conectados(&self) -> Vec<[u8; 32]> {
        let conns = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        conns
            .iter()
            .filter(|(_, l)| l.iter().any(|c| c.papel == PapelDispositivo::Companion))
            .map(|(pk, _)| *pk)
            .collect()
    }

    /// `true` se o par tem conexão ativa com papel `Companion`.
    pub(super) fn par_eh_companion_conectado(&self, par_pub: &[u8; 32]) -> bool {
        {
            let conns = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(l) = conns.get(par_pub)
                && !l.is_empty()
            {
                return l.iter().any(|c| c.papel == PapelDispositivo::Companion);
            }
        }
        // sem conexão registrada (quadro vindo antes do registro): confere o papel no catálogo; em dúvida, fecha.
        match self.carregar_contexto_par_rpc_sync(par_pub) {
            Ok((reg, _, _)) => reg.papel == PapelDispositivo::Companion,
            Err(_) => false,
        }
    }

    /// Vigência (`expira_em`) do atestado ativo do par, `0` se não houver.
    pub(super) fn vigencia_do_par(&self, par_pub: &[u8; 32]) -> i64 {
        CatalogoDono::abrir(&self.caminho_catalogo())
            .ok()
            .and_then(|c| c.listar_atestados().ok())
            .and_then(|l| {
                l.into_iter()
                    .find(|a| &a.device_pub == par_pub && a.anulado_em.is_none())
                    .map(|a| a.atestado.expira_em)
            })
            .unwrap_or(0)
    }

    pub fn caminho_catalogo(&self) -> PathBuf {
        self.pasta_atelier.join(ARQUIVO_CATALOGO)
    }

    /// Caminho do `config.toml` desta instância.
    pub fn caminho_config(&self) -> PathBuf {
        self.estado_cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .clone()
    }

    /// Endereços efetivos atualmente em escuta TCP (vazio quando desligada ou pausada).
    pub fn enderecos_ouvintes(&self) -> Vec<SocketAddr> {
        self.enderecos_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn emitir_tela(&self, ev: Value) {
        if evento_invalida_estado_ui(&ev) {
            self.invalidar_cache_estado();
        }
        self.companion.registrar_sinal_rede(&ev);
        if ev.get("acao").and_then(Value::as_str) == Some("rede")
            && matches!(
                ev.get("evento").and_then(Value::as_str),
                Some(
                    "companion_bancadas_atualizadas"
                        | "companion_somente_leitura"
                        | "par_conectado"
                        | "par_offline"
                        | "par_desconectado"
                        | "log_sincronizado"
                        | "dispositivo_revogado"
                        | "config_mudou"
                )
            )
        {
            self.estado_rede_notify.notify_one();
        }
        let _ = self.tela.send(ev.clone());
        if let Some(tx) = &self.tela_texto {
            let _ = tx.send(ev.to_string());
        }
    }

    /// Caminho da bancada ativa em `cfg` (para detectar se a ativa realmente mudou).
    fn ativa_atual(&self) -> Option<String> {
        self.cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .ativa
            .clone()
    }

    /// `true` se a bancada ativa mudou entre `antes` e `depois` (comparando caminhos).
    fn ativa_mudou(antes: &Option<String>, depois: &Option<String>) -> bool {
        match (antes, depois) {
            (None, None) => false,
            (Some(a), Some(b)) => !workspace::mesmo_caminho(a, b),
            _ => true,
        }
    }

    fn diagnosticar_chaveiro_direto(&self) -> ResRede<()> {
        let res = self.chaveiro.diagnosticar();
        let (ok, erro) = match &res {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        };
        *self
            .cache_diagnostico_chaveiro
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), ok, erro));
        res
    }

    pub(super) async fn chaveiro_diagnosticar_async(&self) -> ResRede<()> {
        let ch = Arc::clone(&self.chaveiro);
        let res = tokio::task::spawn_blocking(move || ch.diagnosticar())
            .await
            .map_err(|e| ErroRede::Io(format!("falha na tarefa do chaveiro: {e}")))?;
        let (ok, erro) = match &res {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        };
        *self
            .cache_diagnostico_chaveiro
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), ok, erro));
        res
    }

    async fn chaveiro_carregar_anel_async(&self, dono_id: String) -> ResRede<Option<AnelChavesRede>> {
        let ch = Arc::clone(&self.chaveiro);
        tokio::task::spawn_blocking(move || ch.carregar_anel(&dono_id))
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao carregar anel no chaveiro: {e}")))?
    }

    async fn chaveiro_guardar_anel_async(
        &self,
        dono_id: String,
        anel: AnelChavesRede,
    ) -> ResRede<()> {
        let ch = Arc::clone(&self.chaveiro);
        let res = tokio::task::spawn_blocking(move || ch.guardar_anel(&dono_id, &anel))
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao gravar anel no chaveiro: {e}")))?;
        self.invalidar_cache_seguranca_carga();
        res
    }

    async fn chaveiro_apagar_anel_async(&self, dono_id: String) -> ResRede<()> {
        let ch = Arc::clone(&self.chaveiro);
        let res = tokio::task::spawn_blocking(move || ch.apagar_anel(&dono_id))
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao apagar anel no chaveiro: {e}")))?;
        self.invalidar_cache_seguranca_carga();
        res
    }

    /// M6: Invalida imediatamente o snapshot em RAM de chaves/confiança/suspensões do `canal_carga`,
    /// avançando o contador de geração sob o lock de escrita para impedir que uma montagem concorrente
    /// em andamento grave um snapshot obsoleto por cima da invalidação.
    pub(super) fn invalidar_cache_seguranca_carga(&self) {
        let mut guard = self
            .cache_seguranca_carga
            .write()
            .unwrap_or_else(|e| e.into_inner());
        self.geracao_cache_seguranca.fetch_add(1, Ordering::SeqCst);
        *guard = None;
        drop(guard);
        // O log/as chaves mudaram: bancadas autorizadas de algum celular podem ter mudado.
        self.estado_rede_notify.notify_one();
    }

    /// M6: Retorna o snapshot em RAM de segurança da carga, populando-o sob demanda a partir de
    /// `catalogo_dono.db` + chaveiro somente em cache miss (zero flood no chaveiro por chunk).
    pub(super) fn obter_cache_seguranca_carga(&self) -> ResRede<Arc<CacheSegurancaCarga>> {
        self.obter_cache_seguranca_carga_com_gancho(|| {})
    }

    /// Implementação interna com gancho após montagem fora do lock (no-op em produção;
    /// permite testar deterministicamente a corrida de geração em testes unitários).
    fn obter_cache_seguranca_carga_com_gancho(
        &self,
        mut apos_leitura: impl FnMut(),
    ) -> ResRede<Arc<CacheSegurancaCarga>> {
        if let Some(arc) = self
            .cache_seguranca_carga
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return Ok(Arc::clone(arc));
        }

        let mut ultimo_snap = None;
        for _ in 0..4 {
            let geracao_inicio = self.geracao_cache_seguranca.load(Ordering::SeqCst);

            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let identidade = cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::NaoAutorizado("identidade de rede ausente no catálogo local".into())
            })?;
            let estado_confianca = cat.reconstruir_estado_atual()?;
            let anel = self
                .chaveiro
                .carregar_anel(&identidade.dono_id)?
                .ok_or_else(|| {
                    ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
                })?;
            let suspensos: HashSet<[u8; 32]> = cat
                .listar_suspensoes()?
                .into_iter()
                .map(|(pk, _, _)| pk)
                .collect();

            let mut workspaces_autorizados = HashMap::new();
            for (&pk, reg) in &estado_confianca.dispositivos {
                // Companion v0.6.0: fora do conjunto da carga (`chunk_pedido` genérico bloqueado nos dois sentidos).
                if reg.status == EstadoDispositivo::Ativo
                    && reg.papel != PapelDispositivo::Companion
                    && !suspensos.contains(&pk)
                    && !estado_confianca.revogados.contains(&pk)
                    && let Ok(lista) = workspaces_autorizados_para_par(&cat, &estado_confianca, reg)
                {
                    let conjunto: HashSet<String> = lista.into_iter().collect();
                    if !conjunto.is_empty() {
                        workspaces_autorizados.insert(pk, conjunto);
                    }
                }
            }

            let mut versoes_workspace = HashMap::new();
            for (bid, mapa_v) in &anel.k_workspace {
                if let Some((&v, _)) = mapa_v.iter().next_back() {
                    versoes_workspace.insert(bid.clone(), v);
                }
            }

            let snap = Arc::new(CacheSegurancaCarga {
                estado_confianca,
                anel,
                suspensos,
                workspaces_autorizados,
                versoes_workspace,
            });
            apos_leitura();

            let mut guard = self
                .cache_seguranca_carga
                .write()
                .unwrap_or_else(|e| e.into_inner());
            if self.geracao_cache_seguranca.load(Ordering::SeqCst) == geracao_inicio {
                *guard = Some(Arc::clone(&snap));
                return Ok(snap);
            }
            // Houve invalidação durante a montagem: descarta o snapshot velho do cache e tenta
            // recarregar imediatamente o estado mais recente.
            drop(guard);
            ultimo_snap = Some(snap);
        }

        // Sob rajada contínua de invalidações, devolve o último snapshot lido sem poluir o cache.
        Ok(ultimo_snap.expect("loop de montagem sempre executa ao menos uma iteração"))
    }

    pub(super) async fn identidade_transporte_async(&self) -> ResRede<IdentidadeTransporte> {
        let caminho = self.caminho_catalogo();
        let ch = Arc::clone(&self.chaveiro);
        tokio::task::spawn_blocking(move || carregar_identidade_transporte(&caminho, ch.as_ref()))
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao carregar identidade de transporte: {e}")))?
    }

    async fn exigir_admin_local_async(&self) -> ResRede<()> {
        let caminho = self.caminho_catalogo();
        let ch = Arc::clone(&self.chaveiro);
        tokio::task::spawn_blocking(move || exigir_admin_no_catalogo(&caminho, ch.as_ref()))
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao verificar permissão admin: {e}")))?
    }

    /// Diagnóstico **passivo** do chaveiro para `estado_atual()` (nunca dispara prompt em loop).
    ///
    /// 1. Runtime ativo ⇒ o anel já está em RAM e o chaveiro foi usado com sucesso: `(true, None)`
    ///    sem tocar o chaveiro do SO.
    /// 2. Cache (60s para OK, 15s de cooldown para erro/trancado), em **qualquer** `estado` da rede.
    /// 3. Single-flight: no máximo uma sonda concorrente; as demais reaproveitam o resultado.
    ///
    /// Ações explícitas do usuário (iniciar/retomar/criar/entrar…) chamam
    /// [`Self::invalidar_cache_chaveiro_e_estado`] para re-testar o chaveiro de imediato.
    fn diagnosticar_chaveiro_leve(&self) -> (bool, Option<String>) {
        if self.runtime_esta_ativo() {
            return (true, None);
        }
        if let Some(r) = self.diagnostico_chaveiro_em_cache() {
            return r;
        }
        let _voo = self
            .voo_diagnostico_chaveiro
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(r) = self.diagnostico_chaveiro_em_cache() {
            return r;
        }
        match self.diagnosticar_chaveiro_direto() {
            Ok(()) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        }
    }

    fn diagnostico_chaveiro_em_cache(&self) -> Option<(bool, Option<String>)> {
        let guarda = self
            .cache_diagnostico_chaveiro
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (inst, ok, erro) = guarda.as_ref()?;
        let ttl = if *ok {
            TTL_CACHE_DIAGNOSTICO_OK
        } else {
            TTL_CACHE_DIAGNOSTICO_ERRO
        };
        (inst.elapsed() < ttl).then(|| (*ok, erro.clone()))
    }

    /// Descarta o cache curto de `GET /api/rede/estado` (próxima consulta recalcula).
    ///
    /// Sem lock: só incrementa a geração, então é seguro chamar de qualquer contexto
    /// (inclusive de dentro de `emitir_tela`) sem esperar um cálculo em andamento.
    pub fn invalidar_cache_estado(&self) {
        self.geracao_estado_ui.fetch_add(1, Ordering::SeqCst);
    }

    /// Descarta o cache do diagnóstico do chaveiro, o cache/disjuntor do chaveiro da Rede e do
    /// Cofre **e** o cache de estado. Chamar nas ações explícitas do usuário
    /// (iniciar/retomar/criar/entrar/parear/reconfigurar a rede) para que "Tentar iniciar agora"
    /// re-teste o chaveiro imediatamente.
    pub fn invalidar_cache_chaveiro_e_estado(&self) {
        *self
            .cache_diagnostico_chaveiro
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.chaveiro.invalidar_cache();
        crate::cofre::liberar_disjuntor_chaveiro();
        self.invalidar_cache_estado();
    }

    /// [`Self::estado_atual`] com cache curto (TTL 1s) e single-flight, para `GET /api/rede/estado`.
    ///
    /// O cálculo roda sob o `Mutex` do cache: N consultas simultâneas viram 1 cálculo. Qualquer
    /// mutação/evento estrutural invalida (geração). Chamadas diretas a `estado_atual()` (testes,
    /// retorno de mutações) continuam sem cache.
    pub fn estado_atual_cacheado(&self) -> ResRede<EstadoRedeUi> {
        let mut guarda = self
            .cache_estado_ui
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let gen_atual = self.geracao_estado_ui.load(Ordering::SeqCst);
        if let Some((gen_cache, inst, estado)) = guarda.as_ref()
            && *gen_cache == gen_atual
            && inst.elapsed() < TTL_CACHE_ESTADO_UI
        {
            return Ok(estado.clone());
        }
        let estado = self.estado_atual()?;
        // Se uma mutação invalidou durante o cálculo, `gen_atual` já ficou para trás e a
        // entrada nasce inválida (a próxima consulta recalcula).
        *guarda = Some((gen_atual, Instant::now(), estado.clone()));
        Ok(estado)
    }

    fn validar_porta(&self, porta: u16) -> ResRede<u16> {
        if porta == 0 && self.permitir_loopback_teste {
            return Ok(0);
        }
        if porta < 1024 {
            return Err(ErroRede::Invalido(
                "a porta da Rede Pessoal deve estar entre 1024 e 65535".into(),
            ));
        }
        Ok(porta)
    }

    /// Liga listeners seletivos e descoberta UDP **somente** se `cfg.preferencias.rede.estado == "ativa"`.
    ///
    /// Quando `"desligada"` ou `"pausada"`, retorna imediatamente com zero socket aberto e zero task.
    pub async fn inicializar_se_ativa(self: &Arc<Self>) -> ResRede<()> {
        let estado = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado != "ativa" {
            return Ok(());
        }
        let g = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || g.semear_preferencias_globais_se_vazia()).await;
        self.iniciar_ouvintes_internos().await?;
        // Upgrade v0.5.3 → v0.5.4: só o admin líder determinístico semeia `geral`/`diretorio`
        // no arranque; os demais esperam o 1º `CatalogoSync` convergir.
        let g = Arc::clone(self);
        if let Ok(Err(e)) =
            tokio::task::spawn_blocking(move || g.semear_canais_padrao(true, true)).await
        {
            eprintln!("[atelier-rede] aviso: falha semeando canais padrão no arranque: {e}");
        }
        Ok(())
    }

    /// ALTO 1.3: `true` se o par anunciou `suporta_sync_chat` no último `CatalogoSync` recebido
    /// nesta conexão (pares v0.5.3 ficam `false`; a marca some quando o par desconecta).
    pub fn par_suporta_sync_chat(&self, par_pub: &[u8; 32]) -> bool {
        self.pares_com_sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(par_pub)
    }

    /// Processa um `CatalogoSyncResposta` de `par_pub` fora do laço de transporte (integração e
    /// testes), com exatamente o mesmo caminho do canal urgente. Devolve `true` quando este nó
    /// venceu um `RebaseDisjunto` (`rebase_disjunto_vencedor_local`).
    #[doc(hidden)]
    pub fn processar_catalogo_sync_resposta(
        &self,
        par_pub: [u8; 32],
        selado: CatalogoSyncSelado,
    ) -> ResRede<bool> {
        self.tratar_catalogo_sync_resposta_sync(par_pub, selado)
            .map(|ef| ef.res.rebase_disjunto_vencedor_local)
    }

    fn registrar_suporte_sync_chat(&self, par_pub: [u8; 32], suporta: bool) {
        let mut set = self
            .pares_com_sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if suporta {
            set.insert(par_pub);
        } else {
            set.remove(&par_pub);
        }
    }

    /// `true` quando listeners/descoberta da Rede Pessoal estão realmente de pé.
    pub fn runtime_esta_ativo(&self) -> bool {
        self.runtime_ativo_flag.load(Ordering::SeqCst)
    }

    fn definir_erro_inicializacao(&self, erro: Option<String>) {
        *self
            .erro_inicializacao
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = erro;
    }

    fn erro_inicializacao_atual(&self) -> Option<String> {
        self.erro_inicializacao
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Como [`Self::inicializar_se_ativa`], mas insiste em segundo plano (5s, 10s, 15s, 30s, 30s...)
    /// enquanto a rede estiver `"ativa"` e o runtime não subir (chaveiro ainda desbloqueando,
    /// porta liberando, interface subindo).
    pub async fn inicializar_se_ativa_com_retry(self: &Arc<Self>) {
        const BACKOFFS: [Duration; 4] = [
            Duration::from_secs(5),
            Duration::from_secs(10),
            Duration::from_secs(15),
            Duration::from_secs(30),
        ];
        Self::inicializar_se_ativa_com_retry_com_backoff(Arc::downgrade(self), &BACKOFFS).await;
    }

    pub(crate) async fn inicializar_se_ativa_com_retry_com_backoff(
        weak: Weak<RedeGerente>,
        backoffs: &[Duration],
    ) {
        let mut tentativa = 0usize;
        let mut ultimo_log: Option<String> = None;
        loop {
            let Some(rede) = weak.upgrade() else {
                return;
            };
            let ativa = {
                let cfg = rede.cfg.read().unwrap_or_else(|e| e.into_inner());
                cfg.preferencias.rede.estado == "ativa"
            };
            if !ativa || rede.runtime_esta_ativo() {
                rede.definir_erro_inicializacao(None);
                return;
            }
            let espera = backoffs
                .get(tentativa)
                .or_else(|| backoffs.last())
                .copied()
                .unwrap_or(Duration::from_secs(30));
            match rede.inicializar_se_ativa().await {
                Ok(()) => {
                    let havia_erro = rede.erro_inicializacao_atual().is_some() || tentativa > 0;
                    rede.definir_erro_inicializacao(None);
                    rede.emitir_tela(json!({ "acao": "rede", "evento": "estado_mudou" }));
                    if havia_erro {
                        eprintln!("atelier: rede pessoal iniciada com sucesso após nova tentativa");
                    }
                    return;
                }
                Err(e) => {
                    let msg = mensagem_erro_inicializacao(&e);
                    rede.definir_erro_inicializacao(Some(msg.clone()));
                    if ultimo_log.as_deref() != Some(msg.as_str()) {
                        eprintln!(
                            "atelier: rede pessoal não iniciou (nova tentativa em {}s): {msg}",
                            espera.as_secs()
                        );
                        ultimo_log = Some(msg);
                        rede.emitir_tela(json!({ "acao": "rede", "evento": "estado_mudou" }));
                    }
                    drop(rede);
                }
            }
            tentativa += 1;
            tokio::time::sleep(espera).await;
        }
    }

    /// Constrói um [`ValidadorCatalogo`] ligado ao `catalogo_dono.db` e ao canal de eventos desta instância.
    pub fn validador_catalogo(&self) -> ValidadorCatalogo {
        ValidadorCatalogo::novo(
            self.caminho_catalogo(),
            Some(self.tela.clone()),
            self.tela_texto.clone(),
        )
    }

    /// Carrega a [`IdentidadeTransporte`] vigente (últimas 2 versões de `K_rede` em carência —
    /// vigente + imediatamente anterior — em [`ChaveSimetrica`], chave Ed25519 e atestado local).
    pub fn identidade_transporte(&self) -> ResRede<IdentidadeTransporte> {
        carregar_identidade_transporte(&self.caminho_catalogo(), self.chaveiro.as_ref())
    }

    /// Abre uma conexão mTLS autenticada (`Urgente` ou `Carga`) com outro par validando por [`ValidadorCatalogo`].
    pub async fn conectar_par(
        &self,
        endereco: SocketAddr,
        canal: CanalTransporte,
    ) -> ResRede<ConexaoAutenticada<ClientTlsStream<TcpStream>>> {
        let identidade = self.identidade_transporte_async().await?;
        let validador = self.validador_catalogo();
        let conn = conectar_canal_rede(
            endereco,
            canal,
            &identidade,
            &validador,
            OpcoesTransporte::default(),
        )
        .await?;
        if let Ok(mut cat) = CatalogoDono::abrir(&self.caminho_catalogo()) {
            let _ = cat.salvar_atestado(&conn.par_atestado);
        }
        Ok(conn)
    }

    /// Abre uma conexão mTLS com outro par e a registra no loop bidirecional (heartbeat + despachante
    /// de [`MensagemControleRede`] + disparo automático de renovação de vigência em `Urgente` — B1).
    pub async fn conectar_e_registrar_par(
        self: &Arc<Self>,
        endereco: SocketAddr,
        canal: CanalTransporte,
    ) -> ResRede<InfoConexaoPar> {
        let conn = self.conectar_par(endereco, canal).await?;
        let info = InfoConexaoPar {
            par_pub: conn.par_pub,
            canal: conn.canal,
            k_rede_versao_negociada: conn.k_rede_versao_negociada,
            somente_renovacao: conn.somente_renovacao,
        };
        Arc::clone(self).registrar_e_servir_conexao_stream(conn, endereco, true);
        Ok(info)
    }

    /// Envia um quadro [`MensagemControleRede`] por uma conexão `Urgente` ativa com `par_pub`.
    pub async fn enviar_controle_para_par(
        &self,
        par_pub: &[u8; 32],
        msg: &MensagemControleRede,
    ) -> ResRede<()> {
        let bytes = serde_json::to_vec(msg).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando MensagemControleRede: {e}"))
        })?;
        let tx = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.get(par_pub)
                .and_then(|lista| lista.iter().find(|c| c.canal == CanalTransporte::Urgente))
                .map(|c| c.tx_enviar.clone())
        }
        .ok_or_else(|| {
            ErroRede::Transporte("nenhuma conexão Urgente ativa para o par informado".into())
        })?;
        tx.send(bytes)
            .await
            .map_err(|_| ErroRede::Transporte("canal Urgente com o par foi encerrado".into()))
    }

    /// Envia um quadro [`MensagemP1`] por uma conexão `Urgente` normal (`!somente_renovacao`) com `par_pub`.
    pub async fn enviar_p1_para_par(
        &self,
        par_pub: &[u8; 32],
        msg: &MensagemP1,
    ) -> ResRede<()> {
        let bytes = serde_json::to_vec(msg).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando MensagemP1: {e}"))
        })?;
        let tx = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.get(par_pub)
                .and_then(|lista| {
                    lista
                        .iter()
                        .find(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
                })
                .map(|c| c.tx_enviar.clone())
        }
        .ok_or_else(|| {
            ErroRede::Transporte("nenhuma conexão Urgente normal ativa para o par informado".into())
        })?;
        tx.send(bytes)
            .await
            .map_err(|_| ErroRede::Transporte("canal Urgente com o par foi encerrado".into()))
    }

    /// Envia um quadro [`MensagemRpc`] por uma conexão `Urgente` normal (`!somente_renovacao`) com `par_pub`.
    pub async fn enviar_rpc_para_par(
        &self,
        par_pub: &[u8; 32],
        msg: &MensagemRpc,
    ) -> ResRede<()> {
        let bytes = serde_json::to_vec(msg).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando MensagemRpc: {e}"))
        })?;
        let tx = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.get(par_pub)
                .and_then(|lista| {
                    lista
                        .iter()
                        .find(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
                })
                .map(|c| c.tx_enviar.clone())
        }
        .ok_or_else(|| {
            ErroRede::Transporte("nenhuma conexão Urgente normal ativa para o par informado".into())
        })?;
        tx.send(bytes)
            .await
            .map_err(|_| ErroRede::Transporte("canal Urgente com o par foi encerrado".into()))
    }

    /// Retorna o último estado de Handoff de tela recebido da rede (expira automaticamente após 15 min).
    pub fn ultimo_handoff_recebido(&self) -> Option<HandoffTelaInfo> {
        let mut guard = self
            .ultimo_handoff_recebido
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((recebido_em, info)) = guard.as_ref() {
            if recebido_em.elapsed() >= TTL_HANDOFF_TELA {
                *guard = None;
                return None;
            }
            return Some(info.clone());
        }
        None
    }

    pub(super) fn cancelar_assinaturas_rpc_do_par(&self, par_pub: &[u8; 32]) {
        let mut mapa = self
            .assinaturas_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let chaves: Vec<ChaveAssinaturaRpc> = mapa
            .keys()
            .filter(|(p, _, _)| p == par_pub)
            .cloned()
            .collect();
        for k in chaves {
            if let Some((_, h)) = mapa.remove(&k) {
                h.abort();
            }
        }
    }

    /// Par `(segurança, estado_ui)` de gerações; muda sempre que autorizações/estado são invalidados.
    fn geracao_estado_companion(&self) -> (u64, u64) {
        (
            self.geracao_cache_seguranca.load(Ordering::SeqCst),
            self.geracao_estado_ui.load(Ordering::SeqCst),
        )
    }

    /// Como `cancelar_recursos_companion_se`, mas só age se a geração ainda é a do snapshot que
    /// originou `revogado` (evita abortar assinaturas recém-criadas com uma lista obsoleta).
    /// Devolve `false` (sem cancelar o restante) quando a geração mudou.
    fn cancelar_recursos_companion_se_geracao_igual(
        &self,
        par_pub: &[u8; 32],
        geracao_esperada: (u64, u64),
        revogado: impl Fn(&str) -> bool,
    ) -> bool {
        {
            let mut mapa = self
                .assinaturas_rpc
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.geracao_estado_companion() != geracao_esperada {
                return false;
            }
            mapa.retain(|(pk, wid, _), (_, tarefa)| {
                if pk == par_pub && revogado(wid) {
                    tarefa.abort();
                    return false;
                }
                true
            });
        }
        if self.geracao_estado_companion() != geracao_esperada {
            return false;
        }
        self.companion.cancelar_recursos_workspace_se(par_pub, &revogado);
        true
    }

    fn cancelar_recursos_companion_se(&self, par_pub: &[u8; 32], revogado: impl Fn(&str) -> bool) {
        self.assinaturas_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(pk, wid, _), (_, tarefa)| {
                if pk == par_pub && revogado(wid) {
                    tarefa.abort();
                    return false;
                }
                true
            });
        self.companion.cancelar_recursos_workspace_se(par_pub, &revogado);
    }

    fn cancelar_todas_assinaturas_rpc(&self) {
        let mut mapa = self
            .assinaturas_rpc
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (_, (_, h)) in mapa.drain() {
            h.abort();
        }
    }

    fn limpar_rpcs_pendentes_do_par(&self, par_pub: &[u8; 32]) {
        self.rpcs_cmd_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (p, _)| p != par_pub);
        self.bastoes_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (p, _)| p != par_pub);
        self.anexos_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|_, (p, _)| p != par_pub);
    }

    fn limpar_todos_rpcs_pendentes(&self) {
        self.rpcs_cmd_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.bastoes_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.anexos_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn device_id_do_par(&self, par_pub: &[u8; 32]) -> String {
        let caminho = self.caminho_catalogo();
        if !caminho.exists() {
            return String::new();
        }
        CatalogoDono::abrir(&caminho)
            .ok()
            .and_then(|cat| cat.obter_dispositivo(par_pub).ok().flatten())
            .map(|r| r.device_id)
            .unwrap_or_default()
    }

    fn resolver_workspace_id_de_alvo(&self, alvo: &str) -> Option<String> {
        let a = alvo.trim();
        if a.is_empty() {
            return None;
        }
        if let Some((bid, _, _)) = self.resolver_workspace_por_chave_ou_id(a) {
            return Some(bid);
        }
        if let Some(bid) = ler_workspace_id_existente(a) {
            return Some(bid);
        }
        if !a.contains('/') && !a.contains('\\') {
            return Some(a.to_string());
        }
        None
    }

    /// Sinaliza que uma bancada (por caminho ou `bancada_id`) recebeu mutação local e deve
    /// disparar push P1 coalescido (debounce ~60 ms) para os pares online. No-op se desligada/pausada
    /// ou desabilitada no Selective Sync desta máquina.
    pub fn notificar_workspace_sujo(&self, caminho_ou_workspace_id: &str) {
        let alvo = caminho_ou_workspace_id.trim();
        if alvo.is_empty() {
            return;
        }
        if let Some(bid) = self.resolver_workspace_id_de_alvo(alvo)
            && !self.workspace_habilitado_localmente(&bid)
        {
            return;
        }
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Workspace {
                alvo: alvo.to_string(),
                excluir_par: None,
            });
        }
    }

    fn notificar_workspace_para_relay(&self, workspace_id: &str, excluir_par: [u8; 32]) {
        if !self.workspace_habilitado_localmente(workspace_id) {
            return;
        }
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Workspace {
                alvo: workspace_id.to_string(),
                excluir_par: Some(excluir_par),
            });
        }
    }

    fn notificar_watermarks_workspace(&self, workspace_id: &str) {
        let bid = workspace_id.trim();
        if bid.is_empty() || !self.workspace_habilitado_localmente(bid) {
            return;
        }
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::WatermarksWorkspace(bid.to_string()));
        }
    }

    /// Sinaliza que uma bancada foi criada ou renomeada localmente e o catálogo do dono deve ser
    /// sincronizado aos pares online. Bancadas pré-existentes marcadas como somente locais (M8)
    /// nunca são publicadas silenciosamente. No-op se desligada/pausada.
    pub fn notificar_catalogo_mudou(&self) {
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Catalogo {
                publicar_novas: true,
                excluir_par: None,
            });
        }
    }

    /// M8 + Selective Sync opt-in:
    /// - Quando `bancadas_sincronizadas.is_some()` (modo seletivo ativo), a bancada recém-criada
    ///   nasce **estritamente local/privada** até o usuário publicá-la explicitamente na rede.
    /// - Quando `bancadas_sincronizadas.is_none()` (modo legado/testes), mantém auto-publicação.
    pub fn notificar_workspace_criado_na_rede(&self, caminho: &str) {
        let modo_seletivo = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.workspaces_sincronizados.is_some()
        };
        if modo_seletivo {
            self.marcar_workspace_local_existente(caminho);
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "estado_mudou",
            }));
            return;
        }
        if let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier) {
            let _ = marcar_workspace_somente_local(caminho, &dev, false);
        }
        self.sincronizar_workspaces_watcher();
        self.notificar_catalogo_mudou();
    }

    /// M8: Sinaliza apenas atualização/renomeação de bancadas já presentes no catálogo,
    /// sem publicar bancadas locais fora do catálogo.
    pub fn notificar_renomeacao_workspace(&self) {
        self.notificar_catalogo_broadcast(None);
    }

    fn notificar_catalogo_broadcast(&self, excluir_par: Option<[u8; 32]>) {
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Catalogo {
                publicar_novas: false,
                excluir_par,
            });
        }
    }

    /// M8: Marca uma bancada local pré-existente (ex.: pasta antiga adicionada ao app) como
    /// estritamente local até ação explícita do usuário.
    pub fn marcar_workspace_local_existente(&self, caminho: &str) {
        if let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier) {
            let _ = marcar_workspace_somente_local(caminho, &dev, true);
        }
    }

    /// Semeia os 9 campos globais atuais de `Estado.cfg` em `preferencias_globais` quando a
    /// tabela no `catalogo_dono.db` ainda estiver vazia (ex.: ao criar a rede ou ao subir uma
    /// rede já ativa pela primeira vez), evitando que mudanças futuras apenas em campos locais
    /// (`zoom`, etc.) emitam novo HLC e garantindo que pares recém-entrados herdem as
    /// preferências globais do fundador automaticamente.
    fn semear_preferencias_globais_se_vazia(&self) -> ResRede<usize> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(0);
        }
        let mut cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(0);
        };
        if let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? {
            let estado = cat.reconstruir_estado_atual()?;
            if estado
                .dispositivos
                .get(&anel.device_ed25519_pub())
                .is_some_and(|r| r.papel != PapelDispositivo::Par)
            {
                return Ok(0);
            }
        }
        if !cat.listar_preferencias_globais()?.is_empty() {
            return Ok(0);
        }
        let prefs = {
            let (cfg_arc, _) = self.estado_cfg_atual();
            cfg_arc
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .preferencias
                .clone()
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let pares = extrair_preferencias_globais_allowlist(&prefs)?;
        cat.gravar_preferencias_globais_locais(&pares, &dev.device_id, agora_ms())
    }

    /// Grava apenas os 9 campos da allowlist global alterados em `preferencias_globais`
    /// do `catalogo_dono.db` com novo HLC local e dispara sync de catálogo aos `Par`es online.
    ///
    /// Campos locais (`zoom`, `janela`, `captura`, `backup`, `lixeira`, `telemetria`, `rede`,
    /// `agentes`) jamais entram na serialização.
    pub fn notificar_preferencias_globais(&self, prefs: &workspace::Preferencias) -> ResRede<usize> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(0);
        }
        let mut cat = CatalogoDono::abrir(&caminho_cat)?;
        if cat.obter_identidade()?.is_none() {
            return Ok(0);
        }
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let pares = extrair_preferencias_globais_allowlist(prefs)?;
        let gravadas = cat.gravar_preferencias_globais_locais(&pares, &dev.device_id, agora_ms())?;
        if gravadas > 0 {
            let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(SinalSyncLocal::Catalogo {
                    publicar_novas: false,
                    excluir_par: None,
                });
            }
        }
        Ok(gravadas)
    }

    /// Sinaliza que `<bancada>/cofre.db` recebeu mutação local e deve disparar sync imediato
    /// (coalescido) com os pares `Par` autorizados online. No-op se desligada/pausada ou
    /// desabilitada no Selective Sync desta máquina.
    pub fn notificar_cofre_sujo(&self, pasta_workspace: &Path) {
        let alvo = pasta_workspace.to_string_lossy().trim().to_string();
        if alvo.is_empty() {
            return;
        }
        if let Some(bid) = self.resolver_workspace_id_de_alvo(&alvo)
            && !self.workspace_habilitado_localmente(&bid)
        {
            return;
        }
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Cofre {
                alvo,
                excluir_par: None,
            });
        }
    }

    fn notificar_cofre_para_relay(&self, workspace_id: &str, excluir_par: [u8; 32]) {
        let bid = workspace_id.trim();
        if bid.is_empty() || !self.workspace_habilitado_localmente(bid) {
            return;
        }
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Cofre {
                alvo: bid.to_string(),
                excluir_par: Some(excluir_par),
            });
        }
    }

    /// Dispara imediatamente uma rodada completa de sync (catálogo + watermarks + lotes P1 + cofre)
    /// para todos os pares online no `canal_urgente`. Quando nenhum `Par` está online, aplica o
    /// fallback `par > librarian` consultando automaticamente o Librarian configurado.
    pub async fn sincronizar_agora(self: &Arc<Self>) -> ResRede<()> {
        let pares: Vec<([u8; 32], mpsc::Sender<Vec<u8>>)> = self.listar_canais_urgentes_normais();
        if pares.is_empty() && !self.listar_librarians_conhecidos().is_empty() {
            self.puxar_do_librarian().await?;
            return Ok(());
        }
        for (par_pub, tx) in pares {
            self.iniciar_sync_p1_em_conexao(par_pub, &tx).await;
            self.enviar_watermarks_para_par(par_pub, &tx, None).await;
        }
        let pares_cofre = self.listar_canais_urgentes_cofre_normais();
        for (par_pub, tx) in pares_cofre {
            self.enviar_watermarks_cofre_para_par(par_pub, &tx, None)
                .await;
            // o chat só vai a pares que entendem `MensagemP1::Chat*` (v0.5.4+)
            if self.par_suporta_sync_chat(&par_pub) {
                self.enviar_watermarks_chat_para_par(par_pub, &tx, None)
                    .await;
            }
        }
        Ok(())
    }

    /// Consulta o estado consolidado da Rede Pessoal para a UI sem criar arquivos no disco
    /// e sem expor segredos de pareamento (`codigo_curto`, `qr_svg`, `qr_payload`).
    pub fn estado_atual(&self) -> ResRede<EstadoRedeUi> {
        let (cfg_rede, workspaces_cfg) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (cfg.preferencias.rede.clone(), cfg.workspaces.clone())
        };

        let (chaveiro_ok, chaveiro_erro) = self.diagnosticar_chaveiro_leve();

        // Lê device.toml apenas se já existir (nunca cria arquivo ao consultar estado!).
        let dev_opt = ler_device_existente(&self.pasta_atelier);
        let device_id = dev_opt.as_ref().map(|d| d.device_id.clone());
        let device_nome = dev_opt.as_ref().map(|d| d.nome.clone());
        let os = dev_opt
            .as_ref()
            .map(|d| d.os.clone())
            .unwrap_or_else(|| os_normalizado().to_string());

        // Abre `catalogo_dono.db` e reconstrói `EstadoConfianca` uma única vez para evitar
        // 3 aberturas SQLite + 3 reconstruções redundantes em cada consulta de `estado_atual`.
        let caminho_cat = self.caminho_catalogo();
        let cat_opt = if caminho_cat.exists() {
            Some(CatalogoDono::abrir(&caminho_cat)?)
        } else {
            None
        };
        let estado_conf_opt = cat_opt
            .as_ref()
            .and_then(|c| c.reconstruir_estado_atual().ok());

        let (dono_id, nick, tag, dispositivos, sinal_atencao, motivo_atencao, conflitos_workspace) =
            self.ler_resumo_catalogo(cat_opt.as_ref(), estado_conf_opt.as_ref())?;

        let porta = self
            .enderecos_ouvintes()
            .first()
            .map(|a| a.port())
            .unwrap_or(cfg_rede.porta);

        let pareamento = self.snapshot_pareamento();
        let (pendencias_sync, conflitos_texto, inbox_total) = self.calcular_metricas_workspaces(
            &workspaces_cfg,
            &cfg_rede,
            device_id.as_deref(),
            cat_opt.as_ref(),
            estado_conf_opt.as_ref(),
        );
        // as ops de chat que faltam chegar aos pares contam como pendência (lidas da RAM, sem tocar o chat.db)
        let pendencias_sync = pendencias_sync.saturating_add(self.pendencias_chat());
        let p1_em_dia = self.calcular_p1_em_dia(
            &cfg_rede,
            &workspaces_cfg,
            inbox_total,
            cat_opt.as_ref(),
            estado_conf_opt.as_ref(),
        );
        let workspaces_rede = self.montar_workspaces_rede_ui(
            &cfg_rede,
            &workspaces_cfg,
            device_id.as_deref(),
            device_nome.as_deref(),
            cat_opt.as_ref(),
            estado_conf_opt.as_ref(),
            &conflitos_workspace,
        );
        let snap_carga = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .snapshot_ui();

        Ok(EstadoRedeUi {
            estado: cfg_rede.estado,
            chaveiro_ok,
            chaveiro_erro,
            dono_id,
            nick,
            tag,
            device_id,
            device_nome,
            os,
            porta,
            interfaces: cfg_rede.interfaces,
            descoberta_lan: cfg_rede.descoberta_lan,
            controle_remoto_bloqueado: cfg_rede.controle_remoto_bloqueado,
            sinal_atencao,
            motivo_atencao,
            dispositivos,
            pareamento,
            pendencias_sync,
            conflitos_workspace,
            p1_em_dia,
            conflitos_texto,
            ultimo_handoff: self.ultimo_handoff_recebido(),
            p0_pendentes: snap_carga.p0_pendentes,
            p2_pendentes: snap_carga.p2_pendentes,
            bytes_pendentes_p0: snap_carga.bytes_pendentes_p0,
            bytes_pendentes_p2: snap_carga.bytes_pendentes_p2,
            taxa_down_bps: snap_carga.taxa_down_bps,
            taxa_up_bps: snap_carga.taxa_up_bps,
            conflitos_arquivo: snap_carga.conflitos_arquivo,
            transferencias_ativas: snap_carga.transferencias_ativas,
            workspaces_rede,
            runtime_ativo: self.runtime_esta_ativo(),
            erro_runtime: self.erro_inicializacao_atual(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn montar_workspaces_rede_ui(
        &self,
        cfg_rede: &ConfigRede,
        workspaces_cfg: &[workspace::Workspace],
        device_id_local: Option<&str>,
        device_nome_local: Option<&str>,
        cat_opt: Option<&CatalogoDono>,
        estado_conf_opt: Option<&EstadoConfianca>,
        conflitos_workspace: &[ConflitoWorkspace],
    ) -> Vec<WorkspaceRedeUi> {
        let conflitos_set: HashSet<&str> = conflitos_workspace
            .iter()
            .map(|c| c.workspace_id.as_str())
            .collect();

        // Outros dispositivos Par ativos (excluindo o próprio)
        let mut outros_pares: Vec<([u8; 32], String)> = Vec::new();
        let mut nome_proprio_cat: Option<String> = None;
        if let Some(ec) = estado_conf_opt {
            for (pk, reg) in &ec.dispositivos {
                if reg.status != EstadoDispositivo::Ativo {
                    continue;
                }
                if device_id_local.is_some_and(|meu| meu == reg.device_id) {
                    nome_proprio_cat = Some(reg.nome.clone());
                    continue;
                }
                if reg.papel == PapelDispositivo::Par {
                    outros_pares.push((*pk, reg.nome.clone()));
                }
            }
        }
        outros_pares.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        let outros_pares_ativos = outros_pares.len();
        let nome_local = nome_proprio_cat
            .or_else(|| {
                device_nome_local
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "Este computador".into());

        let workspaces_por_par_snap = self
            .workspaces_por_par
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // Mapeia bancadas locais por `bancada_id` (lido de `sync_meta` sem criar arquivos!).
        let mut locais_por_id: HashMap<String, workspace::Workspace> = HashMap::new();
        let mut locais_sem_id: Vec<workspace::Workspace> = Vec::new();
        for b in workspaces_cfg {
            if let Some(bid) = ler_workspace_id_existente(&b.caminho) {
                locais_por_id.entry(bid).or_insert_with(|| b.clone());
            } else {
                locais_sem_id.push(b.clone());
            }
        }

        let mut resultado: Vec<WorkspaceRedeUi> = Vec::new();
        let mut ids_vistos: HashSet<String> = HashSet::new();

        // 1. Todas as bancadas conhecidas na rede (`catalogo_bancadas`)
        if let Some(cat) = cat_opt
            && let Ok(lista_cat) = cat.obter_ou_listar_workspaces_sync()
        {
            for bc in lista_cat {
                let bid = bc.workspace_id.trim().to_string();
                if bid.is_empty() || !ids_vistos.insert(bid.clone()) {
                    continue;
                }
                let local_opt = locais_por_id.remove(&bid);
                let presente_local = local_opt.is_some();
                let caminho_local = local_opt.as_ref().map(|b| b.caminho.clone());
                let nome = local_opt
                    .as_ref()
                    .map(|b| b.nome.clone())
                    .unwrap_or_else(|| bc.nome.clone());
                let tem_conflito = conflitos_set.contains(bid.as_str());
                let oculta_local = cfg_rede.workspaces_ocultos.iter().any(|o| o == &bid);
                let habilitada = workspace_habilitado_em_config(cfg_rede, &bid);
                let somente_local = caminho_local
                    .as_deref()
                    .is_some_and(eh_workspace_somente_local);
                let sincronizando = !oculta_local && !tem_conflito && habilitada && !somente_local;

                let mut em_dispositivos = Vec::new();
                if presente_local {
                    em_dispositivos.push(nome_local.clone());
                }
                let mut outros_pares_com_workspace = 0usize;
                for (pk, nome_par) in &outros_pares {
                    if workspaces_por_par_snap
                        .get(pk)
                        .is_some_and(|ids| ids.iter().any(|id| id == &bid))
                    {
                        outros_pares_com_workspace += 1;
                        if !em_dispositivos.contains(nome_par) {
                            em_dispositivos.push(nome_par.clone());
                        }
                    }
                }

                resultado.push(WorkspaceRedeUi {
                    workspace_id: bid,
                    nome,
                    na_rede: true,
                    presente_local,
                    caminho_local,
                    sincronizando,
                    tem_conflito,
                    oculta_local,
                    outros_pares_ativos,
                    outros_pares_com_workspace,
                    em_dispositivos,
                });
            }
        }

        // 2. Bancadas locais ainda fora da rede (com `bancada_id` conhecido)
        for (bid, b) in locais_por_id {
            if !ids_vistos.insert(bid.clone()) {
                continue;
            }
            let oculta_local = cfg_rede.workspaces_ocultos.iter().any(|o| o == &bid);
            resultado.push(WorkspaceRedeUi {
                workspace_id: bid,
                nome: b.nome,
                na_rede: false,
                presente_local: true,
                caminho_local: Some(b.caminho),
                sincronizando: false,
                tem_conflito: false,
                oculta_local,
                outros_pares_ativos,
                outros_pares_com_workspace: 0,
                em_dispositivos: vec![nome_local.clone()],
            });
        }

        // 3. Bancadas locais ainda sem `bancada_id` gravado no SQLite (ex.: pasta nunca aberta)
        for b in locais_sem_id {
            let chave_fallback = format!("local:{}", b.caminho);
            let oculta_local = cfg_rede
                .workspaces_ocultos
                .iter()
                .any(|o| o == &chave_fallback || o == &b.caminho);
            resultado.push(WorkspaceRedeUi {
                workspace_id: chave_fallback,
                nome: b.nome,
                na_rede: false,
                presente_local: true,
                caminho_local: Some(b.caminho),
                sincronizando: false,
                tem_conflito: false,
                oculta_local,
                outros_pares_ativos,
                outros_pares_com_workspace: 0,
                em_dispositivos: vec![nome_local.clone()],
            });
        }

        resultado.sort_by(|a, b| {
            a.nome
                .to_lowercase()
                .cmp(&b.nome.to_lowercase())
                .then_with(|| a.workspace_id.cmp(&b.workspace_id))
        });
        resultado
    }

    #[allow(clippy::type_complexity)]
    fn ler_resumo_catalogo(
        &self,
        cat_opt: Option<&CatalogoDono>,
        estado_conf: Option<&EstadoConfianca>,
    ) -> ResRede<(
        Option<String>,
        Option<String>,
        Option<String>,
        Vec<DispositivoUi>,
        bool,
        Option<String>,
        Vec<ConflitoWorkspace>,
    )> {
        let Some(cat) = cat_opt else {
            return Ok((None, None, None, Vec::new(), false, None, Vec::new()));
        };
        let Some(id) = cat.obter_identidade()? else {
            return Ok((None, None, None, Vec::new(), false, None, Vec::new()));
        };

        let registros = cat.listar_dispositivos()?;
        let atestados_lista = cat.listar_atestados()?;
        let atestados: HashMap<[u8; 32], _> = atestados_lista
            .iter()
            .map(|a| (a.device_pub, a))
            .collect();
        let atestados_ativos: HashMap<[u8; 32], AtestadoVigencia> = atestados_lista
            .iter()
            .filter(|a| a.anulado_em.is_none())
            .map(|a| (a.device_pub, a.atestado.clone()))
            .collect();

        let online_map: HashMap<[u8; 32], String> = {
            let conns = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            conns
                .iter()
                .filter_map(|(pk, lista)| {
                    lista
                        .iter()
                        .find(|c| !c.somente_renovacao)
                        .map(|c| (*pk, c.rota.clone()))
                })
                .collect()
        };

        let enderecos_pares_cfg: BTreeMap<String, Vec<String>> = {
            let (cfg_arc, _) = self.estado_cfg_atual();
            let mut mapa = cfg_arc
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .preferencias
                .rede
                .enderecos_pares
                .clone();
            if !Arc::ptr_eq(&self.cfg, &cfg_arc) {
                let cfg_self = self.cfg.read().unwrap_or_else(|e| e.into_inner());
                for (dev_id, lista) in &cfg_self.preferencias.rede.enderecos_pares {
                    let ent = mapa.entry(dev_id.clone()).or_default();
                    for e in lista {
                        if !ent.contains(e) && ent.len() < LIMITE_ENDERECOS_POR_PAR {
                            ent.push(e.clone());
                        }
                    }
                }
            }
            mapa
        };

        let companions_somente_leitura = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .local
            .companions_somente_leitura
            .clone();
        let agora = agora_unix_secs();
        let mut dispositivos = Vec::with_capacity(registros.len());
        for mut reg in registros {
            let pk = reg.device_pub;
            let reg_at = atestados.get(&pk);
            let vigencia_emitido_em = reg_at.map(|a| a.emitido_em);
            let vigencia_expira_em = reg_at.map(|a| a.expira_em);
            let vigencia_valida = match (reg_at, &estado_conf) {
                (Some(a), Some(ec)) if a.anulado_em.is_none() => {
                    verificar_atestado_com_testemunhas(&a.atestado, ec, &atestados_ativos, agora)
                        .is_ok()
                }
                _ => false,
            };
            let rota = online_map.get(&pk).cloned();
            let online = rota.is_some();
            let workspaces_autorizados = match estado_conf {
                Some(ec)
                    if reg.papel == PapelDispositivo::Companion
                        && reg.status == EstadoDispositivo::Ativo
                        && !ec.revogados.contains(&pk) =>
                {
                    workspaces_autorizados_para_par(cat, ec, &reg).unwrap_or_default()
                }
                _ => Vec::new(),
            };

            if let Some(lista_cfg) = enderecos_pares_cfg.get(&reg.device_id) {
                let mut mesclados: Vec<String> = Vec::new();
                for e in lista_cfg {
                    if !mesclados.contains(e) && mesclados.len() < LIMITE_ENDERECOS_POR_PAR {
                        mesclados.push(e.clone());
                    }
                }
                for e in &reg.enderecos {
                    if !mesclados.contains(e) && mesclados.len() < LIMITE_ENDERECOS_POR_PAR {
                        mesclados.push(e.clone());
                    }
                }
                reg.enderecos = mesclados;
            }

            let somente_leitura = reg.papel == PapelDispositivo::Companion
                && reg.status == EstadoDispositivo::Ativo
                && companions_somente_leitura.contains(&reg.device_id);
            dispositivos.push(DispositivoUi {
                registro: reg,
                device_pub_hex: hex_minusculo(&pk),
                vigencia_emitido_em,
                vigencia_expira_em,
                vigencia_valida,
                online,
                rota,
                workspaces_autorizados,
                somente_leitura,
            });
        }

        let (sinal_atencao, motivo_atencao) = match &estado_conf {
            Some(ec) => (ec.sinal_atencao, ec.motivo_atencao.clone()),
            None => (false, None),
        };

        let conflitos_workspace = cat
            .listar_conflitos_workspaces()?
            .into_iter()
            .map(|c| ConflitoWorkspace {
                tem_cofre: pasta_tem_cofre(&c.caminho_local),
                workspace_id: c.workspace_id,
                nome_rede: c.nome_remoto,
                nome_local: c.nome_local,
                caminho_local: c.caminho_local,
            })
            .collect();

        Ok((
            Some(id.dono_id),
            Some(id.nick),
            Some(id.tag),
            dispositivos,
            sinal_atencao,
            motivo_atencao,
            conflitos_workspace,
        ))
    }

    fn snapshot_pareamento(&self) -> PareamentoEstadoUi {
        let agora = agora_unix_secs();
        let mut sessoes = self.sessoes_sas.lock().unwrap_or_else(|e| e.into_inner());
        sessoes.retain(|_, s| s.expira_em > agora && s.tx_confirmacao.is_some());

        let pendente_aprovacao = sessoes
            .iter()
            .find(|(_, s)| s.lado == "servidor")
            .map(|(id, s)| AprovacaoPendenteUi {
                sessao_id: id.clone(),
                metodo: s.metodo.clone(),
                sas: s.sas.clone(),
                candidato_nome: s.candidato_nome.clone(),
                candidato_os: s.candidato_os.clone(),
                papel: s.papel,
                origem_ip: s.origem_ip.clone(),
            });

        let sas_cliente_pendente = sessoes
            .iter()
            .find(|(_, s)| s.lado == "cliente")
            .and_then(|(id, s)| {
                s.sas.as_ref().map(|sas| SasClientePendenteUi {
                    sessao_id: id.clone(),
                    sas: sas.clone(),
                    papel: s.papel,
                })
            });
        drop(sessoes);

        let ativa = self.janela.esta_aberta();
        if !ativa {
            *self.info_janela.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        let info = self
            .info_janela
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        PareamentoEstadoUi {
            ativa,
            expira_em: if ativa {
                info.as_ref().map(|i| i.expira_em)
            } else {
                None
            },
            tentativas_restantes: if ativa {
                self.janela.tentativas_restantes()
            } else {
                0
            },
            papel_autorizado: if ativa {
                self.janela
                    .papel_autorizado()
                    .or_else(|| info.as_ref().map(|i| i.papel_autorizado))
            } else {
                None
            },
            pendente_aprovacao,
            sas_cliente_pendente,
        }
    }

    /// Cria uma nova Rede Pessoal (§2.2 e §3.1):
    ///
    /// - Falha fechada com [`ErroRede::ChaveiroIndisponivel`] sem tocar em disco se o chaveiro
    ///   estiver indisponível;
    /// - Gera `SementeOffline`, deriva `MaterialRaiz` em RAM, retorna `codigo_recuperacao` 1 única vez
    ///   e zera `semente` e `raiz` antes de retornar;
    /// - Gera `K_rede`, `K_catalogo` e, por bancada local existente, `K_bancada` + `K_cofre_sync`
    ///   independentes;
    /// - Persiste gênese (`seq = 1`, `Delegar`, `capacidades = ["admin"]`, ganchos Worker Remoto
    ///   desligados), atestado inicial (`180d`) e envelopes em `catalogo_dono.db`;
    /// - Atualiza `config.toml` (`estado = "ativa"`), liga listeners seletivos e descoberta UDP.
    pub async fn criar_rede_pessoal(
        self: &Arc<Self>,
        nick: String,
        interfaces: Vec<String>,
        porta: u16,
    ) -> ResRede<ResultadoCriarRede> {
        self.criar_rede_pessoal_com_workspaces(nick, interfaces, porta, None)
            .await
    }

    /// Variante opt-in de [`Self::criar_rede_pessoal`]:
    /// - `bancadas_iniciais = Some(selecionadas)`: publica na rede **apenas** as bancadas locais
    ///   informadas (por caminho, nome ou `bancada_id`), marca as demais locais como privadas
    ///   (`rede_somente_local = 1`) e grava `bancadas_sincronizadas = Some(ids_publicados)`
    ///   (inclusive `Some(vec![])` para 100% opt-in!).
    /// - `bancadas_iniciais = None`: comportamento legado/compatibilidade (`bancadas_sincronizadas = None`).
    pub async fn criar_rede_pessoal_com_workspaces(
        self: &Arc<Self>,
        nick: String,
        interfaces: Vec<String>,
        porta: u16,
        workspaces_iniciais: Option<Vec<String>>,
    ) -> ResRede<ResultadoCriarRede> {
        self.invalidar_cache_chaveiro_e_estado();
        // 1. Validar entrada e chaveiro (em spawn_blocking) ANTES de qualquer escrita em disco.
        self.chaveiro_diagnosticar_async().await?;

        let nick_limpo = nick.trim().trim_start_matches('@').to_string();
        if nick_limpo.is_empty() {
            return Err(ErroRede::Invalido(
                "informe um apelido (@nick) para criar a Rede Pessoal".into(),
            ));
        }

        let porta_cfg = self.validar_porta(porta)?;
        let interfaces_resolvidas = self.resolver_e_validar_interfaces(&interfaces)?;

        if self.caminho_catalogo().exists() {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            if cat.obter_identidade()?.is_some() {
                return Err(ErroRede::Invalido(
                    "já existe uma Rede Pessoal configurada neste dispositivo".into(),
                ));
            }
        }

        // 2. Pré-vincular ouvintes TCP ANTES de gravar chaveiro ou catálogo!
        //    Se a porta/interface falhar, devolve Err limpo sem tocar no disco nem no chaveiro.
        let ouvintes_pre = vincular_ouvintes_seletivos(
            &interfaces_resolvidas,
            porta_cfg,
            self.permitir_loopback_teste,
        )
        .await?;

        // 3. Semente offline e derivação de MaterialRaiz exclusivamente em RAM.
        let semente = SementeOffline::gerar()?;
        let codigo_recuperacao = semente.formatar_codigo();
        let raiz = semente.derivar_raiz();
        let dono_id = raiz.dono_id();
        let raiz_pub = raiz.dono_pub();
        let r_pub = raiz.r_pub();
        let tag = raiz.tag_visual();

        // 4. DeviceLocal + AnelChavesRede + chaves operacionais CSPRNG independentes.
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(format!("falha ao carregar device.toml: {e}")))?;

        let mut anel = AnelChavesRede::gerar_novo_dispositivo()?;
        let device_pub = anel.device_ed25519_pub();
        let device_x25519_pub = anel.device_x25519_pub();

        let k_rede = ChaveSimetrica::gerar_aleatoria()?;
        let k_catalogo = ChaveSimetrica::gerar_aleatoria()?;
        anel.k_rede.insert(1, *k_rede.as_bytes());
        anel.k_catalogo.insert(1, *k_catalogo.as_bytes());

        let mut chaves_versao: BTreeMap<String, u32> = BTreeMap::new();
        chaves_versao.insert("rede".into(), 1);
        chaves_versao.insert("catalogo_dono".into(), 1);

        let mut envelopes: Vec<EnvelopeChave> = Vec::new();
        for dest in [&r_pub, &device_x25519_pub] {
            envelopes.push(criar_envelope_chave(
                "rede",
                1,
                TipoChave::Rede,
                dest,
                k_rede.as_bytes(),
            )?);
            envelopes.push(criar_envelope_chave(
                "catalogo_dono",
                1,
                TipoChave::Catalogo,
                dest,
                k_catalogo.as_bytes(),
            )?);
        }

        // `K_canal_v1` dos canais padrão (`geral` e `diretorio`) já nascem no log assinado da gênese.
        for cid in CANAIS_PADRAO {
            let k_canal = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_canal
                .entry(cid.to_string())
                .or_default()
                .insert(1, *k_canal.as_bytes());
            let escopo = format!("{PREFIXO_ESCOPO_CANAL}{cid}");
            chaves_versao.insert(escopo.clone(), 1);
            for dest in [&r_pub, &device_x25519_pub] {
                envelopes.push(criar_envelope_chave(
                    &escopo,
                    1,
                    TipoChave::Canal,
                    dest,
                    k_canal.as_bytes(),
                )?);
            }
        }

        let (workspaces_cfg, ocultas_cfg, agentes_disponiveis) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                cfg.workspaces.clone(),
                cfg.preferencias.rede.workspaces_ocultos.clone(),
                coletar_agentes_disponiveis(&cfg),
            )
        };

        let modo_seletivo_criacao = workspaces_iniciais.is_some();
        let filtro_iniciais = workspaces_iniciais.unwrap_or_default();

        let agora_iso = crate::db::agora();
        let mut workspaces_cat: Vec<WorkspaceCatalogo> = Vec::new();
        let workspaces_preparados: Vec<(String, String)> = {
            let bancs = workspaces_cfg.clone();
            let dev_clone = dev.clone();
            let ocultas_c = ocultas_cfg.clone();
            let filtro_c = filtro_iniciais.clone();
            tokio::task::spawn_blocking(move || -> ResRede<Vec<(String, String)>> {
                let mut saida = Vec::new();
                let mut vistas: BTreeSet<String> = BTreeSet::new();
                for b in &bancs {
                    let Some(workspace_id) = obter_ou_garantir_workspace_id(&b.caminho, &dev_clone)?
                    else {
                        continue;
                    };
                    if !vistas.insert(workspace_id.clone()) {
                        continue;
                    }
                    let oculta = ocultas_c.iter().any(|o| o == &workspace_id);
                    let selecionada = if modo_seletivo_criacao {
                        !oculta
                            && filtro_c.iter().any(|sel| {
                                let s = sel.trim();
                                !s.is_empty()
                                    && (workspace::mesmo_caminho(&b.caminho, s)
                                        || b.nome.eq_ignore_ascii_case(s)
                                        || workspace_id == s)
                            })
                    } else {
                        !oculta
                    };
                    if !selecionada {
                        let _ = marcar_workspace_somente_local(&b.caminho, &dev_clone, true);
                        continue;
                    }
                    let _ = marcar_workspace_somente_local(&b.caminho, &dev_clone, false);
                    match crate::db::abrir_conexao_sync(&workspace::banco_da(&b.caminho), &dev_clone)
                    {
                        Ok(conn_b) => garantir_semente_p1_sync(&conn_b, &dev_clone, &b.caminho),
                        Err(e) => eprintln!(
                            "[atelier-sync] aviso: falha abrindo '{}' para semear sync_ops (será retentado): {e}",
                            b.caminho
                        ),
                    }
                    saida.push((workspace_id, b.nome.clone()));
                }
                Ok(saida)
            })
            .await
            .map_err(|e| ErroRede::Io(format!("falha preparando bancadas locais: {e}")))??
        };
        let ids_publicados_criacao: Vec<String> = workspaces_preparados
            .iter()
            .map(|(bid, _)| bid.clone())
            .collect();

        for (workspace_id, nome_workspace) in workspaces_preparados {
            let k_workspace = ChaveSimetrica::gerar_aleatoria()?;
            let k_cofre = ChaveSimetrica::gerar_aleatoria()?;
            let escopo_b = crate::contratos_v1::escopo_workspace(&workspace_id);
            let escopo_c = crate::contratos_v1::escopo_cofre(&workspace_id);

            anel.k_workspace
                .entry(workspace_id.clone())
                .or_default()
                .insert(1, *k_workspace.as_bytes());
            anel.k_cofre_sync
                .entry(workspace_id.clone())
                .or_default()
                .insert(1, *k_cofre.as_bytes());

            chaves_versao.insert(escopo_b.clone(), 1);
            chaves_versao.insert(escopo_c.clone(), 1);

            for dest in [&r_pub, &device_x25519_pub] {
                envelopes.push(criar_envelope_chave(
                    &escopo_b,
                    1,
                    TipoChave::Workspace,
                    dest,
                    k_workspace.as_bytes(),
                )?);
                envelopes.push(criar_envelope_chave(
                    &escopo_c,
                    1,
                    TipoChave::CofreSync,
                    dest,
                    k_cofre.as_bytes(),
                )?);
            }

            workspaces_cat.push(WorkspaceCatalogo {
                workspace_id,
                nome: nome_workspace,
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                metadados_json: "{}".into(),
                atualizado_em: agora_iso.clone(),
            });
        }

        // 5. Evento gênese (seq = 1, Delegar, assinado pela raiz Ed25519).
        let envelopes_hashes: Vec<[u8; 32]> = envelopes.iter().map(|e| e.hash_blake3).collect();
        let payload_genese = PayloadDelegar {
            device_id: dev.device_id.clone(),
            x25519_pub: device_x25519_pub,
            nome: dev.nome.clone(),
            papel: PapelDispositivo::Par,
            capacidades: vec!["admin".into()],
            os: dev.os.clone(),
            agentes_disponiveis,
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes,
            chaves_versao,
        };
        let payload_json = serde_json::to_string(&payload_genese).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando payload gênese: {e}"))
        })?;
        let mut evento_genese = EventoLogDispositivos {
            seq: 1,
            hash_anterior: [0u8; 32],
            hash: [0u8; 32],
            tipo: TipoEventoLog::Delegar,
            ator_pub: raiz_pub,
            alvo_pub: Some(device_pub),
            payload_json,
            assinatura: Vec::new(),
            criado_em: agora_iso.clone(),
        };
        evento_genese.hash = evento_genese.calcular_hash();
        evento_genese.assinatura = raiz.assinar_com_raiz(&evento_genese.hash).to_vec();

        // 6. Atestado de vigência inicial (180d) assinado pelo dispositivo + raiz.
        let agora_secs = agora_unix_secs();
        let device_signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let cabeca_genese = super::tipos::CabecaLog {
            seq: 1,
            hash: evento_genese.hash,
        };
        let mut atestado = criar_atestado_renovacao(
            &dono_id,
            PapelDispositivo::Par,
            vec!["admin".into()],
            cabeca_genese,
            agora_secs,
            &device_signing,
        )?;
        let sig_raiz = raiz.assinar_com_raiz(&atestado.bytes_para_assinar());
        atestado.assinaturas.push(AssinaturaAtestado {
            assinante_pub: raiz_pub,
            assinatura: sig_raiz.to_vec(),
        });

        // 7. C2: Gravar o anel no chaveiro (em spawn_blocking) ANTES de gravar o catálogo!
        self.chaveiro_guardar_anel_async(dono_id.clone(), anel)
            .await?;

        // 8. C2: Gravar o catálogo em UMA ÚNICA transação atômica; se falhar, rollback do chaveiro.
        let mut catalogo = match CatalogoDono::abrir(&self.caminho_catalogo()) {
            Ok(c) => c,
            Err(e) => {
                let _ = self.chaveiro_apagar_anel_async(dono_id.clone()).await;
                return Err(e);
            }
        };
        match catalogo.inicializar_rede_atomica(
            &IdentidadeRede {
                dono_id: dono_id.clone(),
                raiz_pub,
                r_pub,
                nick: nick_limpo.clone(),
                tag: tag.clone(),
                criado_em: agora_iso,
                nick_atualizado_em: agora_secs,
            },
            &evento_genese,
            &atestado,
            &envelopes,
            &workspaces_cat,
            agora_secs,
        ) {
            Ok(estado_genese) => {
                // `catalogo_canais` é projeção do log (autoridade); falha aqui é reparada no 1º sync.
                let _ = catalogo.sincronizar_canais_com_estado(&estado_genese, agora_secs);
            }
            Err(e) => {
                drop(catalogo);
                let _ = self.chaveiro_apagar_anel_async(dono_id.clone()).await;
                return Err(e);
            }
        }
        drop(catalogo);
        let _ = self.semear_preferencias_globais_se_vazia();
        self.invalidar_cache_seguranca_carga();

        // 9. Zera explicitamente semente e raiz da RAM antes de prosseguir.
        drop(raiz);
        drop(semente);
        drop(k_rede);
        drop(k_catalogo);

        // 10. A PARTIR DAQUI A REDE FOI PERSISTIDA: NUNCA DESCARTAR `codigo_recuperacao`!
        //     Qualquer erro não-fatal ao salvar config.toml ou subir serviços vira `aviso: Some(...)`.
        let mut avisos: Vec<String> = Vec::new();
        let interfaces_str: Vec<String> = interfaces_resolvidas
            .iter()
            .map(ToString::to_string)
            .collect();
        let aplicar_cfg_criacao = |cfg: &mut Config| {
            cfg.preferencias.rede.estado = "ativa".into();
            cfg.preferencias.rede.porta = porta_cfg;
            cfg.preferencias.rede.interfaces = interfaces_str.clone();
            if modo_seletivo_criacao {
                cfg.preferencias.rede.workspaces_sincronizados =
                    Some(ids_publicados_criacao.clone());
            }
        };
        {
            let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
            let mesmo_arc = Arc::ptr_eq(&self.cfg, &cfg_arc);
            {
                let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                aplicar_cfg_criacao(&mut cfg);
                if mesmo_arc
                    && let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg)
                {
                    avisos.push(format!("falha ao salvar config.toml: {e}"));
                }
            }
            if !mesmo_arc {
                let mut cfg_est = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
                aplicar_cfg_criacao(&mut cfg_est);
                if let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg_est) {
                    avisos.push(format!("falha ao salvar config.toml: {e}"));
                }
            }
        }

        if let Err(e) = self.iniciar_ouvintes_com_listeners(ouvintes_pre).await {
            avisos.push(format!(
                "rede criada, mas houve erro ao ativar serviços auxiliares: {e}"
            ));
        }

        let porta_efetiva = self
            .enderecos_ouvintes()
            .first()
            .map(|a| a.port())
            .unwrap_or(porta_cfg);

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "estado": "ativa",
            "dono_id": dono_id,
        }));

        let aviso = if avisos.is_empty() {
            None
        } else {
            Some(avisos.join("; "))
        };

        Ok(ResultadoCriarRede {
            codigo_recuperacao,
            dono_id,
            nick: nick_limpo,
            tag,
            device_id: dev.device_id,
            porta: porta_efetiva,
            interfaces: interfaces_str,
            aviso,
        })
    }

    /// Pausa a Rede Pessoal (Modo Offline §2.3): fecha listeners TCP, encerra conexões ativas,
    /// fecha janela de pareamento, aborta tarefas de pareamento, revoga/rotaciona eventuais
    /// delegações em voo sem ACK e encerra descoberta UDP sem revogar nem desparear pares ativos.
    pub async fn pausar_rede(self: &Arc<Self>) -> ResRede<()> {
        self.invalidar_cache_chaveiro_e_estado();
        let estado_atual = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado_atual == "desligada" {
            return Err(ErroRede::Invalido(
                "a Rede Pessoal está desligada; crie ou entre em uma rede antes de pausar".into(),
            ));
        }

        let g_drenar = Arc::clone(self);
        let pendentes_ack = tokio::task::spawn_blocking(move || g_drenar.cancelar_pareamento_e_drenar())
            .await
            .unwrap_or_default();
        self.revogar_delegacoes_sem_ack(pendentes_ack).await;
        // #150: marca a pausa ANTES de parar os ouvintes (derruba sessões e pontes, inclusive as que estão abrindo,
        // e nenhuma abre até retomar)
        self.portal_tela.definir_rede_pausada(true);
        self.parar_ouvintes_e_conexoes().await;
        self.portal_tela.derrubar_todas("rede_pausada");
        self.invalidar_cache_seguranca_carga();

        {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado = "pausada".into();
            workspace::salvar_em(&self.caminho_config(), &cfg)
                .map_err(|e| ErroRede::Io(e.to_string()))?;
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "estado": "pausada",
        }));
        Ok(())
    }

    /// Retoma a Rede Pessoal a partir do estado `"pausada"` (Modo Offline §2.3).
    ///
    /// Também recupera uma rede `"ativa"` cujo runtime não subiu (ex.: chaveiro ainda bloqueado
    /// no login): tenta subir os ouvintes e, em falha, registra `erro_runtime` para a UI.
    pub async fn retomar_rede(self: &Arc<Self>) -> ResRede<()> {
        self.invalidar_cache_chaveiro_e_estado();
        self.portal_tela.definir_rede_pausada(false);
        let r = self.retomar_rede_interno().await;
        if let Err(e) = &r {
            let ativa = {
                let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
                cfg.preferencias.rede.estado == "ativa"
            };
            if ativa && !self.runtime_esta_ativo() {
                self.definir_erro_inicializacao(Some(mensagem_erro_inicializacao(e)));
                self.emitir_tela(json!({ "acao": "rede", "evento": "estado_mudou" }));
            }
        }
        r
    }

    async fn retomar_rede_interno(self: &Arc<Self>) -> ResRede<()> {
        self.chaveiro_diagnosticar_async().await?;

        if !self.caminho_catalogo().exists() {
            return Err(ErroRede::Invalido(
                "nenhuma Rede Pessoal configurada para retomar".into(),
            ));
        }
        // Confirma identidade e anel acessíveis antes de mudar estado.
        let _ = self.identidade_transporte_async().await?;

        {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado = "ativa".into();
            workspace::salvar_em(&self.caminho_config(), &cfg)
                .map_err(|e| ErroRede::Io(e.to_string()))?;
        }

        self.invalidar_cache_seguranca_carga();
        let g_sem = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || g_sem.semear_preferencias_globais_se_vazia())
            .await;
        self.iniciar_ouvintes_internos().await?;

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "estado": "ativa",
        }));
        Ok(())
    }

    /// Atualiza porta, interfaces, descoberta LAN e kill-switch de controle remoto.
    ///
    /// Valida porta (`1024..=65535`) e interfaces (rejeita `0.0.0.0`, `::`, `fe80::` e IPs públicos)
    /// e reinicia listeners se ativa.
    pub async fn atualizar_config(
        self: &Arc<Self>,
        req: AtualizarConfigRede,
    ) -> ResRede<ConfigRede> {
        self.invalidar_cache_chaveiro_e_estado();
        if let Some(porta) = req.porta {
            self.validar_porta(porta)?;
        }

        let interfaces_validadas = match &req.interfaces {
            Some(lista) => {
                if lista.is_empty() {
                    return Err(ErroRede::Invalido(
                        "selecione ao menos uma interface privada (LAN ou Tailscale)".into(),
                    ));
                }
                let ips = self.validar_ips_explicitos(lista)?;
                Some(ips.into_iter().map(|ip| ip.to_string()).collect::<Vec<_>>())
            }
            None => None,
        };

        let (rede_cfg, precisa_reiniciar) = {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            let mut mudou_transporte = false;

            if let Some(p) = req.porta
                && cfg.preferencias.rede.porta != p
            {
                cfg.preferencias.rede.porta = p;
                mudou_transporte = true;
            }
            if let Some(ifaces) = interfaces_validadas
                && cfg.preferencias.rede.interfaces != ifaces
            {
                cfg.preferencias.rede.interfaces = ifaces;
                mudou_transporte = true;
            }
            if let Some(desc) = req.descoberta_lan
                && cfg.preferencias.rede.descoberta_lan != desc
            {
                cfg.preferencias.rede.descoberta_lan = desc;
                mudou_transporte = true;
            }
            if let Some(bloq) = req.controle_remoto_bloqueado {
                cfg.preferencias.rede.controle_remoto_bloqueado = bloq;
            }

            workspace::salvar_em(&self.caminho_config(), &cfg)
                .map_err(|e| ErroRede::Io(e.to_string()))?;
            self.invalidar_cache_estado();

            let ativa = cfg.preferencias.rede.estado == "ativa";
            (cfg.preferencias.rede.clone(), ativa && mudou_transporte)
        };

        // Kill-switch ligado: derruba na hora as assinaturas e transferências do Companion ANTES de reiniciar ouvintes.
        if req.controle_remoto_bloqueado == Some(true) {
            self.encerrar_sessoes_companion();
            self.portal_tela.derrubar_todas("controle_remoto_bloqueado");
        }
        if req.controle_remoto_bloqueado.is_some() {
            self.reconciliar_detector_nativo_tela();
        }

        if precisa_reiniciar {
            self.iniciar_ouvintes_internos().await?;
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "config_mudou",
            "controle_remoto_bloqueado": rede_cfg.controle_remoto_bloqueado,
        }));

        Ok(rede_cfg)
    }

    /// Abre a janela explícita de pareamento (`ALPN atelier-pair/1`, TTL 3 min, máx. 3 tentativas)
    /// travada no `papel_autorizado` escolhido pelo admin (e opcionalmente `bancadas_autorizadas`
    /// para `Companion`).
    ///
    /// Os segredos (`codigo_curto`, `qr_payload`, `qr_svg`) são devolvidos **exclusivamente**
    /// nesta resposta e nunca reexpostos em `GET /api/rede/estado`.
    pub async fn iniciar_pareamento(
        &self,
        papel_autorizado: PapelDispositivo,
        workspaces_autorizados: Vec<String>,
    ) -> ResRede<DadosPareamentoUi> {
        self.invalidar_cache_chaveiro_e_estado();
        let estado_rede = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado_rede != "ativa" {
            return Err(ErroRede::Invalido(
                "a Rede Pessoal precisa estar ativa para iniciar o pareamento".into(),
            ));
        }

        self.exigir_admin_local_async().await?;

        let (fp, enderecos) = {
            let rt = self.runtime.lock().await;
            let ativo = rt.as_ref().ok_or_else(|| {
                ErroRede::Transporte("ouvintes de rede não estão ativos".into())
            })?;
            let addrs: Vec<String> = ativo
                .enderecos_ouvintes
                .iter()
                .map(ToString::to_string)
                .collect();
            (ativo.cert.fingerprint_sha256, addrs)
        };

        if enderecos.is_empty() {
            return Err(ErroRede::Transporte(
                "nenhum endereço de escuta disponível para pareamento".into(),
            ));
        }

        // Limpa sessões de aprovação pendentes anteriores do lado servidor.
        {
            let mut sessoes = self.sessoes_sas.lock().unwrap_or_else(|e| e.into_inner());
            sessoes.retain(|_, s| s.lado != "servidor");
        }

        // Só o `Companion` leva bancadas. Nome, caminho, `bancada:<uuid>` ou UUID são resolvidos para o
        // `bancada_id` canônico (a comparação de permissão é sempre contra o UUID) e qualquer item que
        // não bata em nenhuma bancada conhecida aborta o pareamento — nunca vira lista vazia calada.
        let workspaces_limpas: Vec<String> = if papel_autorizado == PapelDispositivo::Companion {
            self.resolver_workspaces_no_catalogo(&workspaces_autorizados)?
        } else {
            Vec::new()
        };

        // M5: Novo sinalizador atômico de cancelamento para esta janela de pareamento.
        *self
            .pareamento_cancelado
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(AtomicBool::new(false));

        let dados = self.janela.abrir_com_opcoes(
            Duration::from_secs(PAREAMENTO_TTL_SEGS),
            fp,
            enderecos.clone(),
            papel_autorizado,
            workspaces_limpas.clone(),
        )?;
        let expira_em = agora_unix_secs() + dados.ttl.as_secs() as i64;
        let fp_hex = hex_minusculo(&fp);
        let tentativas_restantes = self.janela.tentativas_restantes();

        {
            let mut info = self.info_janela.lock().unwrap_or_else(|e| e.into_inner());
            *info = Some(InfoJanelaAberta {
                expira_em,
                papel_autorizado,
            });
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "pareamento_aberto",
            "expira_em": expira_em,
            "tentativas_restantes": tentativas_restantes,
            "papel_autorizado": papel_autorizado,
        }));

        Ok(DadosPareamentoUi {
            codigo_curto: dados.codigo_curto,
            qr_payload: dados.payload_qr_json,
            qr_svg: dados.qr_svg,
            fingerprint_sha256: fp_hex,
            enderecos,
            expira_em,
            tentativas_restantes,
            papel_autorizado,
            workspaces_autorizados: workspaces_limpas,
        })
    }

    /// Reúne as bancadas conhecidas (catálogo da rede ∪ configuração local) para resolver pedidos
    /// de liberação a um `Companion`. `compartilhada` só é verdadeira com entrada no catálogo **e**
    /// `K_bancada` no anel: sem isso o celular nunca receberia a chave e ficaria sem a bancada.
    fn coletar_workspaces_candidatas(
        &self,
        cat: &CatalogoDono,
        anel: &AnelChavesRede,
    ) -> ResRede<Vec<WorkspaceCandidata>> {
        let mut mapa: BTreeMap<String, WorkspaceCandidata> = BTreeMap::new();
        let mut no_catalogo: BTreeSet<String> = BTreeSet::new();
        for b in cat.listar_workspaces()? {
            no_catalogo.insert(b.workspace_id.clone());
            let c = mapa
                .entry(b.workspace_id.clone())
                .or_insert_with(|| WorkspaceCandidata {
                    workspace_id: b.workspace_id.clone(),
                    nomes: Vec::new(),
                    caminho: None,
                    compartilhada: false,
                });
            if !b.nome.trim().is_empty() && !c.nomes.contains(&b.nome) {
                c.nomes.push(b.nome);
            }
        }
        let locais = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        for b in locais {
            let Some(id) = ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            let c = mapa.entry(id.clone()).or_insert_with(|| WorkspaceCandidata {
                workspace_id: id,
                nomes: Vec::new(),
                caminho: None,
                compartilhada: false,
            });
            if !b.nome.trim().is_empty() && !c.nomes.contains(&b.nome) {
                c.nomes.push(b.nome);
            }
            c.caminho = Some(b.caminho);
        }
        Ok(mapa
            .into_values()
            .map(|mut c| {
                c.compartilhada =
                    no_catalogo.contains(&c.workspace_id) && anel.k_workspace.contains_key(&c.workspace_id);
                c
            })
            .collect())
    }

    /// Resolve `pedidas` (UUID, `bancada:<uuid>`, nome ou caminho) para `bancada_id` canônicos usando
    /// o catálogo e o anel locais. Ver [`resolver_bancadas_autorizadas`].
    fn resolver_workspaces_no_catalogo(&self, pedidas: &[String]) -> ResRede<Vec<String>> {
        if pedidas.iter().all(|p| p.trim().is_empty()) {
            return Ok(Vec::new());
        }
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat
            .obter_identidade()?
            .ok_or_else(|| ErroRede::Invalido("Rede Pessoal não inicializada neste dispositivo".into()))?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;
        let candidatas = self.coletar_workspaces_candidatas(&cat, &anel)?;
        resolver_workspaces_autorizados(pedidas, &candidatas)
    }

    /// Troca **imediatamente** o conjunto de bancadas liberadas a um `Companion` já pareado, sem
    /// novo pareamento nem revogação.
    ///
    /// - Só o admin local (par `admin` ativo deste PC) pode chamar; o alvo precisa ser um `Companion`
    ///   ativo (nunca `Par`/`Librarian`, revogado, aposentado ou suspenso).
    /// - `bancadas_autorizadas` aceita UUID, `bancada:<uuid>`, nome ou caminho; item desconhecido ou
    ///   ambíguo devolve erro e nada é gravado. A lista informada **substitui** a atual.
    /// - O log de dispositivos só acumula envelopes vigentes: o diff vira **um** evento `Rotacionar`
    ///   (sem alterar nenhuma versão de chave) com `envelopes_hashes` = `K_bancada` (todas as versões
    ///   do anel) seladas só para o `x25519_pub` do celular nas bancadas **adicionadas** e
    ///   `envelopes_removidos` = envelopes vigentes dele nas bancadas **removidas**. Eventos antigos
    ///   não mudam. `K_cofre_sync`, `K_canal`, `K_catalogo` e `K_rede` nunca são tocados aqui.
    /// - A autorização é derivada dos envelopes vigentes, então vale já na próxima RPC
    ///   (`companion_hello`, `conversa_listar`…); numa remoção as conexões do celular são derrubadas para que
    ///   assinaturas/streams abertos percam o acesso e ele refaça o `companion_hello`.
    ///
    /// Devolve os `bancada_id` canônicos agora autorizados (ordenados).
    pub async fn atualizar_workspaces_companion(
        &self,
        device_id: &str,
        workspaces_autorizados: Vec<String>,
    ) -> ResRede<Vec<String>> {
        self.exigir_admin_local_async().await?;

        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat
            .obter_identidade()?
            .ok_or_else(|| ErroRede::Invalido("Rede Pessoal não inicializada neste dispositivo".into()))?;
        let anel = self
            .chaveiro_carregar_anel_async(identidade.dono_id.clone())
            .await?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        if !estado.eh_admin_ativo(&proprio_pub) {
            return Err(ErroRede::NaoAutorizado(
                "somente um par com capacidade 'admin' ativo pode alterar as bancadas de um celular".into(),
            ));
        }

        let alvo = device_id.trim();
        if alvo.is_empty() {
            return Err(ErroRede::Invalido("informe o dispositivo (celular) a alterar".into()));
        }
        let reg = localizar_dispositivo(&estado, alvo)?.clone();
        if reg.papel != PapelDispositivo::Companion {
            return Err(ErroRede::NaoAutorizado(format!(
                "'{}' não é um celular (Companion): só o Companion tem bancadas liberadas por dispositivo",
                reg.nome
            )));
        }
        if reg.status != EstadoDispositivo::Ativo
            || estado.revogados.contains(&reg.device_pub)
            || cat.esta_suspenso(&reg.device_pub)?
        {
            return Err(ErroRede::DispositivoRevogado(format!(
                "o celular '{}' não está ativo na rede (revogado, aposentado ou suspenso)",
                reg.nome
            )));
        }

        let candidatas = self.coletar_workspaces_candidatas(&cat, &anel)?;
        let desejadas: Vec<String> = resolver_workspaces_autorizados(&workspaces_autorizados, &candidatas)?;
        let desejadas_set: BTreeSet<&str> = desejadas.iter().map(String::as_str).collect();

        let atuais: BTreeSet<String> = workspaces_autorizados_para_par(&cat, &estado, &reg)?
            .into_iter()
            .collect();
        let adicionadas: Vec<&String> = desejadas.iter().filter(|b| !atuais.contains(*b)).collect();
        let removidas: BTreeSet<&str> = atuais
            .iter()
            .map(String::as_str)
            .filter(|b| !desejadas_set.contains(b))
            .collect();

        if adicionadas.is_empty() && removidas.is_empty() {
            return Ok(atuais.into_iter().collect());
        }

        // Envelopes novos: SOMENTE `K_bancada` (todas as versões do anel, para abrir ops históricas),
        // seladas apenas para este celular. Nunca `K_cofre_sync` nem `K_canal`.
        let mut envelopes_novos: Vec<EnvelopeChave> = Vec::new();
        for bid in &adicionadas {
            let mapa_v = anel.k_workspace.get(bid.as_str()).ok_or_else(|| {
                ErroRede::Invalido(format!(
                    "a bancada '{bid}' não tem chave no anel local; compartilhe-a na Rede Pessoal antes"
                ))
            })?;
            let escopo = crate::contratos_v1::escopo_workspace(&bid);
            for (&v, k) in mapa_v {
                envelopes_novos.push(criar_envelope_chave(
                    &escopo,
                    v,
                    TipoChave::Workspace,
                    &reg.x25519_pub,
                    k,
                )?);
            }
        }
        debug_assert!(envelopes_novos.iter().all(|e| e.tipo_chave == TipoChave::Workspace));

        let mut envelopes_removidos: Vec<[u8; 32]> = Vec::new();
        if !removidas.is_empty() {
            for env in cat.listar_envelopes_para_destinatario(&reg.x25519_pub)? {
                if env.tipo_chave == TipoChave::Workspace
                    && estado.hashes_envelopes_vigentes.contains(&env.hash_blake3)
                {
                    let bid = env.escopo_id.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE).unwrap_or(&env.escopo_id);
                    if removidas.contains(bid) {
                        envelopes_removidos.push(env.hash_blake3);
                    }
                }
            }
        }

        let payload = PayloadRotacionar {
            motivo: Some(format!("companion_bancadas:{}", reg.device_id)),
            nova_chave_versao: BTreeMap::new(),
            envelopes_hashes: envelopes_novos.iter().map(|e| e.hash_blake3).collect(),
            envelopes_removidos,
            substituir_envelopes: false,
        };
        let chave_admin = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let evento = EventoLogDispositivos::criar_rotacionar(
            estado.cabeca_log.seq + 1,
            estado.cabeca_log.hash,
            &payload,
            crate::db::agora(),
            &chave_admin,
        )?;
        let agora_secs = agora_unix_secs();
        let estado_novo = cat.anexar_evento_com_envelopes_e_workspaces(&evento, &envelopes_novos, &[], agora_secs)?;
        let finais: Vec<String> = workspaces_autorizados_para_par(&cat, &estado_novo, &reg)?;
        drop(cat);

        self.invalidar_cache_seguranca_carga();
        // Remoção: quem estava conectado perde na hora streams/assinaturas (que guardam a lista antiga)
        // e refaz o hello. Só adição não derruba nada: cada RPC reavalia o log e o hello já lista a nova.
        if !removidas.is_empty() {
            self.derrubar_conexoes_de(&[reg.device_pub]);
            // a conexão caiu antes do push: os envios de anexo dos Workspaces removidos somem aqui mesmo
            self.companion.descartar_uploads_se(&reg.device_pub, &|wid: &str| removidas.contains(wid));
        }
        self.notificar_catalogo_broadcast(None);
        self.invalidar_cache_estado();
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "companion_bancadas_atualizadas",
            "device_id": reg.device_id,
            "device_pub_hex": hex_minusculo(&reg.device_pub),
            "bancadas_autorizadas": finais,
        }));
        Ok(finais)
    }

    /// Fecha a janela de pareamento imediatamente, rejeita aprovações pendentes, aborta
    /// todas as tarefas/sockets de pareamento em andamento (§2.3 / A7) e dispara revogação +
    /// rotação automática para qualquer delegação que já havia sido commitada sem ACK (M5).
    pub fn cancelar_pareamento(self: &Arc<Self>) {
        let pendentes = self.cancelar_pareamento_e_drenar();
        if pendentes.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let g_rev = Arc::clone(self);
            handle.spawn(async move {
                g_rev.revogar_delegacoes_sem_ack(pendentes).await;
            });
        } else {
            // M5: Chamado fora de um runtime Tokio — executa revogação em runtime isolado sem
            // jamais descartar delegações pendentes sem ACK!
            let g_rev = Arc::clone(self);
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(g_rev.revogar_delegacoes_sem_ack(pendentes));
            }
        }
    }

    fn cancelar_pareamento_e_drenar(&self) -> Vec<String> {
        // M5: Sinaliza cancelamento ANTES de fechar janela/abortar tarefas para impedir que
        // qualquer `emitir_delegacao_e_boas_vindas` em `spawn_blocking` grave novo `Delegar`.
        {
            let flag = self
                .pareamento_cancelado
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            flag.store(true, Ordering::SeqCst);
        }

        // Mantém o registro fechado a novas tarefas até terminar a drenagem.
        let ingressos = self.cancelamentos_ingresso.lock().unwrap_or_else(|e| e.into_inner());
        for flag in ingressos.values() {
            flag.store(true, Ordering::SeqCst);
        }

        self.janela.fechar();
        *self.info_janela.lock().unwrap_or_else(|e| e.into_inner()) = None;

        let mut sessoes = self.sessoes_sas.lock().unwrap_or_else(|e| e.into_inner());
        for (_, mut s) in sessoes.drain() {
            if let Some(tx) = s.tx_confirmacao.take() {
                let _ = tx.send(false);
            }
        }
        drop(sessoes);

        // A7: Aborta imediatamente todas as tarefas/sockets de pareamento em voo.
        let mut tarefas = self
            .tarefas_pareamento
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for (_, abort_h) in tarefas.drain() {
            abort_h.abort();
        }
        drop(tarefas);

        // M5 + Borda #1: Adquire a barreira de emissão de delegação para aguardar qualquer
        // `emitir_delegacao_e_boas_vindas` que já tinha passado da checagem terminar de gravar
        // e registrar em `delegacoes_aguardando_ack`, drenando tudo atomicamente!
        let _barreira = self
            .barreira_emissao_delegacao
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pendentes: Vec<String> = self
            .delegacoes_aguardando_ack
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, device_id)| device_id)
            .collect();
        drop(_barreira);

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "pareamento_fechado",
        }));

        pendentes
    }

    async fn revogar_delegacoes_sem_ack(self: &Arc<Self>, device_ids: Vec<String>) {
        for device_id in device_ids {
            match self
                .revogar_dispositivo(
                    &device_id,
                    Some("pareamento cancelado/pausado antes da confirmação (ACK) do novo dispositivo".into()),
                )
                .await
            {
                Ok(_) | Err(ErroRede::DispositivoRevogado(_)) => {}
                Err(err_rev) => {
                    self.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "sinal_atencao",
                        "device_id": device_id,
                        "motivo": format!(
                            "pareamento abortado sem ACK; falha ao revogar/rotacionar automaticamente: {err_rev}"
                        ),
                    }));
                }
            }
        }
    }

    /// Confirma ou recusa a aprovação humana pendente (SAS no PAKE ou aprovação de dispositivo no QR).
    pub fn confirmar_sas(&self, sessao_id: &str, aceito: bool) -> ResRede<ResultadoConfirmarSas> {
        let mut sessoes = self.sessoes_sas.lock().unwrap_or_else(|e| e.into_inner());
        let mut sessao = sessoes.remove(sessao_id).ok_or_else(|| {
            ErroRede::Pareamento(format!(
                "sessão de aprovação '{sessao_id}' não encontrada ou expirada"
            ))
        })?;
        let tx = sessao.tx_confirmacao.take().ok_or_else(|| {
            ErroRede::Pareamento("decisão já foi enviada para esta sessão".into())
        })?;
        let _ = tx.send(aceito);

        Ok(ResultadoConfirmarSas {
            sessao_id: sessao_id.to_string(),
            aceito,
            lado: sessao.lado.to_string(),
        })
    }

    /// Aguarda a conclusão da entrada na rede (lado cliente PAKE) após `confirmar_sas`.
    pub async fn aguardar_entrada_concluida(
        &self,
        sessao_id: &str,
    ) -> ResRede<ResultadoEntradaConcluida> {
        let rx = {
            let mut mapa = self
                .resultados_entrada
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            mapa.remove(sessao_id)
        }
        .ok_or_else(|| {
            ErroRede::Pareamento(format!(
                "nenhuma entrada pendente encontrada para a sessão '{sessao_id}'"
            ))
        })?;

        tokio::time::timeout(Duration::from_secs(30), rx)
            .await
            .map_err(|_| ErroRede::Timeout("tempo esgotado aguardando conclusão do pareamento".into()))?
            .map_err(|_| ErroRede::Pareamento("tarefa de pareamento encerrada inesperadamente".into()))?
    }

    /// Entra em uma Rede Pessoal existente via QR Code (com fingerprint SHA-256 exato + aprovação
    /// humana no dispositivo confiável) ou via endereço + código curto PAKE (retornando SAS de 6 dígitos).
    pub async fn entrar_na_rede(
        self: &Arc<Self>,
        req: ReqEntrarRede,
    ) -> ResRede<ResultadoEntrarRede> {
        self.invalidar_cache_chaveiro_e_estado();
        self.chaveiro_diagnosticar_async().await?;

        if self.caminho_catalogo().exists() {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            if cat.obter_identidade()?.is_some() {
                return Err(ErroRede::Invalido(
                    "este dispositivo já pertence a uma Rede Pessoal".into(),
                ));
            }
        }

        // C2: Validar e PRÉ-VINCULAR ouvintes TCP ANTES de parear ou gravar chaveiro/catálogo!
        let (porta_cfg_atual, interfaces_cfg_atuais) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                cfg.preferencias.rede.porta,
                cfg.preferencias.rede.interfaces.clone(),
            )
        };
        let porta_efetiva_bind = match req.porta {
            Some(p) => self.validar_porta(p)?,
            None => {
                if self.permitir_loopback_teste && porta_cfg_atual == PORTA_PADRAO {
                    0
                } else {
                    self.validar_porta(porta_cfg_atual)?
                }
            }
        };
        let ips_finais = match req.interfaces.as_ref() {
            Some(lista) if !lista.is_empty() => self.validar_ips_explicitos(lista)?,
            _ => self.resolver_e_validar_interfaces(&interfaces_cfg_atuais)?,
        };
        let interfaces_finais: Vec<String> = ips_finais.iter().map(ToString::to_string).collect();
        let ouvintes_pre = vincular_ouvintes_seletivos(
            &ips_finais,
            porta_efetiva_bind,
            self.permitir_loopback_teste,
        )
        .await?;

        let papel = req.papel.unwrap_or(PapelDispositivo::Par);
        let modo_seletivo = req.modo_seletivo.unwrap_or(false);
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(format!("falha ao carregar device.toml: {e}")))?;
        let nome_disp = req
            .nome_dispositivo
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| dev.nome.clone());

        let agentes_disponiveis = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            coletar_agentes_disponiveis(&cfg)
        };

        let anel = AnelChavesRede::gerar_novo_dispositivo()?;
        let solicitacao = SolicitacaoDelegacao {
            device_id: dev.device_id.clone(),
            device_pub: anel.device_ed25519_pub(),
            x25519_pub: anel.device_x25519_pub(),
            nome: nome_disp,
            papel,
            os: dev.os.clone(),
            agentes_disponiveis,
        };

        // Caminho 1: entrada por QR Code (fingerprint SHA-256 exato + aprovação humana no servidor)
        if let Some(qr_str) = req
            .qr_payload
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let payload_qr = PayloadQrPareamento::from_json(qr_str)?;
            let mut enderecos_alvo: Vec<SocketAddr> = Vec::new();
            if let Some(end) = req.endereco.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                enderecos_alvo.push(parse_socket_addr(end)?);
            }
            for e in &payload_qr.enderecos {
                if let Ok(addr) = e.parse::<SocketAddr>()
                    && !enderecos_alvo.contains(&addr)
                {
                    enderecos_alvo.push(addr);
                }
            }
            if enderecos_alvo.is_empty() {
                return Err(ErroRede::FormatoInvalido(
                    "payload QR não contém nenhum endereço IP:porta válido".into(),
                ));
            }

            let mut ultimo_erro = None;
            let mut resultado_ok: Option<(SocketAddr, EntradaPersistida)> = None;
            for addr in enderecos_alvo {
                let g_persist = Arc::clone(self);
                let anel_tent = anel.clone();
                let dev_tent = dev.clone();
                // B3: Valida o pacote e grava chaveiro + catálogo ANTES de enviar AckBoasVindas!
                match parear_cliente_por_qr_com_confirmacao(
                    addr,
                    &payload_qr,
                    solicitacao.clone(),
                    TIMEOUT_CONEXAO_PAREAMENTO,
                    move |boas_vindas| async move {
                        g_persist
                            .persistir_entrada_cliente(
                                anel_tent,
                                &dev_tent,
                                boas_vindas,
                                modo_seletivo,
                            )
                            .await
                    },
                )
                .await
                {
                    Ok((persistida, _)) => {
                        resultado_ok = Some((addr, persistida));
                        break;
                    }
                    Err(e) => {
                        let eh_seguranca = matches!(
                            &e,
                            ErroRede::Pareamento(_)
                                | ErroRede::Cripto(_)
                                | ErroRede::NaoAutorizado(_)
                                | ErroRede::AssinaturaInvalida(_)
                                | ErroRede::VigenciaInvalida(_)
                                | ErroRede::ChaveiroIndisponivel(_)
                        ) || e.to_string().contains("handshake TLS");
                        ultimo_erro = Some(e);
                        if eh_seguranca {
                            break;
                        }
                    }
                }
            }

            let (addr_ok, persistida) = match resultado_ok {
                Some(r) => r,
                None => {
                    return Err(ultimo_erro.unwrap_or_else(|| {
                        ErroRede::Transporte("não foi possível conectar a nenhum endereço do QR".into())
                    }));
                }
            };

            let concluido = self
                .concluir_ativacao_pos_entrada(
                    persistida,
                    Some(addr_ok),
                    interfaces_finais,
                    porta_efetiva_bind,
                    ouvintes_pre,
                    modo_seletivo,
                )
                .await;
            return Ok(ResultadoEntrarRede::Concluido {
                dono_id: concluido.dono_id,
                nick: concluido.nick,
                tag: concluido.tag,
                device_id: concluido.device_id,
                conflitos_workspace: concluido.conflitos_workspace,
                aviso: concluido.aviso,
            });
        }

        // Caminho 2: entrada por código curto PAKE + conferência SAS de 6 dígitos
        let endereco_str = req
            .endereco
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ErroRede::Invalido(
                    "informe 'qr_payload' ou 'endereco' + 'codigo_curto' para entrar na rede".into(),
                )
            })?;
        let codigo_curto = req
            .codigo_curto
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ErroRede::Invalido("informe 'codigo_curto' para pareamento por PAKE".into())
            })?;

        let _ = normalizar_codigo_curto(codigo_curto)?;
        let addr = parse_socket_addr(endereco_str)?;

        let sessao_id = Uuid::new_v4().to_string();
        let (tx_sas, rx_sas) = oneshot::channel::<String>();
        let (tx_conf, rx_conf) = oneshot::channel::<bool>();
        let (tx_res, rx_res) = oneshot::channel::<ResRede<ResultadoEntradaConcluida>>();

        let gerente_clone = Arc::clone(self);
        let sessao_clone = sessao_id.clone();
        let codigo_owned = codigo_curto.to_string();
        let pair_id = self.prox_pair_id.fetch_add(1, Ordering::Relaxed);
        let gerente_cleanup = Arc::clone(self);

        let handle = tokio::spawn(async move {
            let g_persist = Arc::clone(&gerente_clone);
            let dev_c = dev.clone();
            // B3: Valida o pacote e grava chaveiro + catálogo ANTES de enviar AckBoasVindas!
            let res_pake = parear_cliente_por_codigo_com_confirmacao(
                addr,
                &codigo_owned,
                solicitacao,
                ConfirmacaoSas {
                    tx_sas,
                    rx_confirmacao: rx_conf,
                },
                TIMEOUT_CONEXAO_PAREAMENTO,
                move |boas_vindas| async move {
                    g_persist
                        .persistir_entrada_cliente(anel, &dev_c, boas_vindas, modo_seletivo)
                        .await
                },
            )
            .await;

            let res_final = match res_pake {
                Ok((persistida, _)) => Ok(gerente_clone
                    .concluir_ativacao_pos_entrada(
                        persistida,
                        Some(addr),
                        interfaces_finais,
                        porta_efetiva_bind,
                        ouvintes_pre,
                        modo_seletivo,
                    )
                    .await),
                Err(e) => Err(e),
            };

            gerente_cleanup
                .tarefas_pareamento
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&pair_id);

            if let Err(ref e) = res_final {
                gerente_clone.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_erro",
                    "lado": "cliente",
                    "sessao_id": sessao_clone,
                    "erro": e.to_string(),
                }));
            }
            let _ = tx_res.send(res_final);
        });
        self.tarefas_pareamento
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pair_id, handle.abort_handle());

        // Aguarda derivação do SAS (ou erro imediato de conexão / código curto errado).
        match tokio::time::timeout(TIMEOUT_CONEXAO_PAREAMENTO, rx_sas).await {
            Ok(Ok(sas)) => {
                let expira_em = agora_unix_secs() + PAREAMENTO_TTL_SEGS as i64;
                self.sessoes_sas
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        sessao_id.clone(),
                        SessaoAprovacaoPendente {
                            lado: "cliente",
                            metodo: "pake".into(),
                            sas: Some(sas.clone()),
                            candidato_nome: String::new(),
                            candidato_os: String::new(),
                            papel,
                            origem_ip: None,
                            tx_confirmacao: Some(tx_conf),
                            expira_em,
                        },
                    );
                self.resultados_entrada
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(sessao_id.clone(), rx_res);

                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_sas",
                    "lado": "cliente",
                    "sessao_id": sessao_id,
                    "sas": sas,
                    "papel": papel,
                }));

                Ok(ResultadoEntrarRede::AguardandoSas {
                    sessao_id,
                    sas,
                    papel,
                })
            }
            Ok(Err(_)) => match rx_res.await {
                Ok(Err(e)) => Err(e),
                _ => Err(ErroRede::Pareamento(
                    "pareamento interrompido antes da conferência SAS".into(),
                )),
            },
            Err(_) => {
                if let Some(ab) = self
                    .tarefas_pareamento
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&pair_id)
                {
                    ab.abort();
                }
                Err(ErroRede::Timeout(
                    "tempo esgotado aguardando handshake PAKE com o dispositivo confiável".into(),
                ))
            }
        }
    }

    /// B3: Valida `PacoteBoasVindas`, abre envelopes e persiste chaveiro + catálogo atomicamente
    /// **ANTES** de o protocolo de pareamento enviar `AckBoasVindas` ao servidor.
    async fn persistir_entrada_cliente(
        self: &Arc<Self>,
        mut anel: AnelChavesRede,
        dev: &DeviceLocal,
        boas_vindas: PacoteBoasVindas,
        modo_seletivo: bool,
    ) -> ResRede<EntradaPersistida> {
        let extra: PayloadExtraBoasVindas = serde_json::from_slice(&boas_vindas.payload_extra)
            .map_err(|e| {
                ErroRede::FormatoInvalido(format!("payload_extra inválido nas boas-vindas: {e}"))
            })?;

        if extra.identidade.dono_id != boas_vindas.dono_id {
            return Err(ErroRede::AssinaturaInvalida(
                "dono_id das boas-vindas diverge da identidade recebida".into(),
            ));
        }
        if dono_id_de_pub(&extra.identidade.raiz_pub) != extra.identidade.dono_id {
            return Err(ErroRede::AssinaturaInvalida(
                "dono_id não corresponde à raiz_pub recebida".into(),
            ));
        }

        // Valida toda a cadeia do log contra `raiz_pub`.
        let estado_conf = reconstruir_estado(&extra.identidade.raiz_pub, &extra.log_eventos)?;
        let proprio_pub = anel.device_ed25519_pub();
        let reg_local = estado_conf.dispositivos.get(&proprio_pub).ok_or_else(|| {
            ErroRede::NaoAutorizado("este dispositivo não consta no log assinado recebido".into())
        })?;
        if reg_local.status != EstadoDispositivo::Ativo {
            return Err(ErroRede::NaoAutorizado(
                "este dispositivo não está ativo no log assinado recebido".into(),
            ));
        }

        // Abre todos os envelopes X25519 endereçados a este dispositivo, validando hashes no log.
        let proprio_x25519 = anel.device_x25519_pub();
        for env in &boas_vindas.envelopes {
            if env.destinatario_pub != proprio_x25519 {
                continue;
            }
            if !estado_conf.hashes_envelopes_vigentes.contains(&env.hash_blake3) {
                return Err(ErroRede::AssinaturaInvalida(format!(
                    "envelope de '{}' v{} não consta nos hashes assinados do log",
                    env.escopo_id, env.chave_versao
                )));
            }
            if env.tipo_chave == TipoChave::Canal
                || env.escopo_id.starts_with(PREFIXO_ESCOPO_CANAL)
            {
                let sou_par = estado_conf
                    .dispositivos
                    .get(&proprio_pub)
                    .is_some_and(|r| r.papel == PapelDispositivo::Par);
                if !sou_par {
                    return Err(ErroRede::NaoAutorizado(
                        "envelope Canal rejeitado: dispositivo local não está autorizado como 'par'"
                            .into(),
                    ));
                }
                validar_envelope_canal(env, &estado_conf, &extra.identidade.r_pub)?;
            }
            let chave = abrir_envelope_chave(&anel.device_x25519_priv, env)?;
            inserir_chave_no_anel(&mut anel, env, *chave.as_bytes())?;
        }

        if anel.k_rede_vigente().is_none() {
            return Err(ErroRede::Cripto(
                "pacote de boas-vindas não continha K_rede válida para este dispositivo".into(),
            ));
        }

        // Completa o AtestadoVigencia pré-assinado pelo admin delegador com nossa própria assinatura.
        let mut atestado = boas_vindas.atestado.ok_or_else(|| {
            ErroRede::VigenciaInvalida("pacote de boas-vindas sem atestado de vigência".into())
        })?;
        let servidor_pub = atestado
            .assinaturas
            .first()
            .map(|a| a.assinante_pub)
            .filter(|pk| *pk != proprio_pub)
            .or_else(|| {
                extra
                    .log_eventos
                    .iter()
                    .rev()
                    .find(|ev| {
                        ev.tipo == TipoEventoLog::Delegar && ev.alvo_pub == Some(proprio_pub)
                    })
                    .map(|ev| ev.ator_pub)
                    .filter(|pk| *pk != proprio_pub)
            });
        let signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
        assinar_atestado(&mut atestado, &signing);

        let agora_secs = agora_unix_secs();
        verificar_atestado(
            &atestado,
            &estado_conf,
            &extra.identidade.dono_id,
            &extra.identidade.raiz_pub,
            agora_secs,
        )?;

        // Detecta conflitos com bancadas locais pré-existentes (§2.2 — NUNCA faz merge cego!)
        // e marca bancadas locais pré-existentes fora do catálogo da rede como estritamente
        // locais (M8), para nunca serem publicadas silenciosamente sem consentimento.
        // Em `modo_seletivo == true`, nenhuma bancada da rede é sincronizada automaticamente na
        // entrada, portanto conflitos só serão detectados quando o usuário ativar cada bancada.
        let (conflitos, workspaces_pre_existentes) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            let confs = if modo_seletivo {
                Vec::new()
            } else {
                detectar_conflitos_workspace(&cfg.workspaces, &extra.workspaces)
            };
            (confs, cfg.workspaces.clone())
        };
        let ids_rede: BTreeSet<&str> = extra
            .workspaces
            .iter()
            .map(|b| b.workspace_id.as_str())
            .collect();
        for b_loc in &workspaces_pre_existentes {
            let id_loc = ler_workspace_id_existente(&b_loc.caminho);
            if id_loc.as_deref().is_none_or(|id| !ids_rede.contains(id)) {
                let _ = marcar_workspace_somente_local(&b_loc.caminho, dev, true);
            }
        }
        let conflitos_reg: Vec<ConflitoWorkspaceRegistro> = conflitos
            .iter()
            .map(|c| ConflitoWorkspaceRegistro {
                workspace_id: c.workspace_id.clone(),
                nome_remoto: c.nome_rede.clone(),
                caminho_local: c.caminho_local.clone(),
                nome_local: c.nome_local.clone(),
                detectado_em: agora_secs,
            })
            .collect();

        // C2 + B3: Grava o chaveiro (spawn_blocking) ANTES do catálogo e usa transação atômica!
        let dono_id = extra.identidade.dono_id.clone();
        self.chaveiro_guardar_anel_async(dono_id.clone(), anel)
            .await?;

        let mut cat = match CatalogoDono::abrir(&self.caminho_catalogo()) {
            Ok(c) => c,
            Err(e) => {
                let _ = self.chaveiro_apagar_anel_async(dono_id.clone()).await;
                return Err(e);
            }
        };
        match cat.entrar_rede_atomica(
            &extra.identidade,
            &extra.log_eventos,
            &atestado,
            &extra.atestados,
            &boas_vindas.envelopes,
            &extra.workspaces,
            &conflitos_reg,
            agora_secs,
        ) {
            Ok(estado_entrada) => {
                if estado_entrada
                    .dispositivos
                    .get(&proprio_pub)
                    .is_some_and(|r| r.papel == PapelDispositivo::Par)
                {
                    let _ = cat.sincronizar_canais_com_estado(&estado_entrada, agora_secs);
                }
            }
            Err(e) => {
                drop(cat);
                let _ = self.chaveiro_apagar_anel_async(dono_id).await;
                return Err(e);
            }
        }
        drop(cat);
        self.invalidar_cache_seguranca_carga();

        Ok(EntradaPersistida {
            identidade: extra.identidade,
            device_id: dev.device_id.clone(),
            proprio_pub,
            servidor_pub,
            estado_conf,
            enderecos_pares: boas_vindas.enderecos_pares,
            conflitos,
        })
    }

    /// Conclui a ativação pós-commit da entrada na rede usando os ouvintes pré-vinculados.
    /// Como chaveiro e catálogo já foram commitados, falhas auxiliares em `config.toml` ou
    /// serviços secundários viram `aviso: Some(...)` (igual ao C2 do `criar_rede_pessoal`).
    async fn concluir_ativacao_pos_entrada(
        self: &Arc<Self>,
        persistida: EntradaPersistida,
        addr_servidor: Option<SocketAddr>,
        interfaces_finais: Vec<String>,
        porta_efetiva_bind: u16,
        ouvintes_pre: Vec<TcpListener>,
        modo_seletivo: bool,
    ) -> ResultadoEntradaConcluida {
        let mut avisos: Vec<String> = Vec::new();
        let proprios_pre: Vec<SocketAddr> = ouvintes_pre
            .iter()
            .filter_map(|l| l.local_addr().ok())
            .collect();

        let mut enderecos_srv_brutos: Vec<String> = persistida.enderecos_pares;
        if let Some(a) = addr_servidor {
            let s = a.to_string();
            if !enderecos_srv_brutos.contains(&s) {
                enderecos_srv_brutos.push(s);
            }
        }
        let enderecos_srv: Vec<String> = filtrar_e_deduplicar_enderecos_par(
            &enderecos_srv_brutos,
            &proprios_pre,
            self.permitir_loopback_teste,
        );

        let alvo_device_ids: Vec<String> = if enderecos_srv.is_empty() {
            Vec::new()
        } else if let Some(srv_pub) = persistida.servidor_pub
            && let Some(reg_srv) = persistida.estado_conf.dispositivos.get(&srv_pub)
            && srv_pub != persistida.proprio_pub
            && reg_srv.status == EstadoDispositivo::Ativo
        {
            vec![reg_srv.device_id.clone()]
        } else {
            persistida
                .estado_conf
                .dispositivos
                .iter()
                .filter(|(pk, reg)| {
                    **pk != persistida.proprio_pub && reg.status == EstadoDispositivo::Ativo
                })
                .map(|(_, reg)| reg.device_id.clone())
                .collect()
        };

        let aplicar_cfg = |cfg: &mut Config| {
            cfg.preferencias.rede.estado = "ativa".into();
            cfg.preferencias.rede.interfaces = interfaces_finais.clone();
            cfg.preferencias.rede.porta = porta_efetiva_bind;
            if modo_seletivo {
                cfg.preferencias.rede.workspaces_sincronizados = Some(Vec::new());
            }
            for dev_id in &alvo_device_ids {
                let lista = cfg
                    .preferencias
                    .rede
                    .enderecos_pares
                    .entry(dev_id.clone())
                    .or_default();
                mesclar_enderecos_deduplicados(lista, &enderecos_srv);
            }
        };

        {
            let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
            let mesmo_arc = Arc::ptr_eq(&self.cfg, &cfg_arc);
            {
                let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                aplicar_cfg(&mut cfg);
                if mesmo_arc
                    && let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg)
                {
                    avisos.push(format!("falha ao salvar config.toml: {e}"));
                }
            }
            if !mesmo_arc {
                let mut cfg_est = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
                aplicar_cfg(&mut cfg_est);
                if let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg_est) {
                    avisos.push(format!("falha ao salvar config.toml: {e}"));
                }
            }
        }

        if let Err(e) = self.iniciar_ouvintes_com_listeners(ouvintes_pre).await {
            avisos.push(format!(
                "entrada concluída, mas houve erro ao ativar serviços auxiliares: {e}"
            ));
        }

        let aviso = if avisos.is_empty() {
            None
        } else {
            Some(avisos.join("; "))
        };

        let concluido = ResultadoEntradaConcluida {
            dono_id: persistida.identidade.dono_id,
            nick: persistida.identidade.nick,
            tag: persistida.identidade.tag,
            device_id: persistida.device_id,
            conflitos_workspace: persistida.conflitos.clone(),
            aviso,
        };

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "pareamento_concluido",
            "lado": "cliente",
            "dono_id": concluido.dono_id,
            "nick": concluido.nick,
            "tag": concluido.tag,
            "device_id": concluido.device_id,
            "conflitos_bancada": persistida.conflitos,
        }));
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "estado": "ativa",
            "dono_id": concluido.dono_id,
        }));

        concluido
    }

    /// Resolve explicitamente um conflito de bancada pós-pareamento (A8 / §2.2):
    /// - Valida que `bancada_id` está realmente na tabela persistida `conflitos_bancadas`;
    /// - `"pasta_separada"`: registra a bancada da rede em `<pasta_atelier>/bancadas/<slug>-rede`
    ///   mantendo a bancada local intacta;
    /// - `"arquivar_local"`: usa **exclusivamente** `std::fs::rename` atômico (jamais cópia +
    ///   `remove_dir_all`), falhando com orientação clara em pt-BR se a pasta/banco estiver em uso.
    pub fn resolver_conflito_workspace(
        &self,
        workspace_id: &str,
        nome_rede: &str,
        escolha: &str,
    ) -> ResRede<ResultadoResolverConflito> {
        if escolha != "pasta_separada" && escolha != "arquivar_local" {
            return Err(ErroRede::Invalido(format!(
                "escolha inválida '{escolha}': use 'pasta_separada' ou 'arquivar_local'"
            )));
        }

        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let pendentes = cat.listar_conflitos_workspaces()?;
        let conflito = pendentes
            .into_iter()
            .find(|c| c.workspace_id == workspace_id)
            .ok_or_else(|| {
                ErroRede::Invalido(format!(
                    "nenhum conflito pendente encontrado para a bancada '{workspace_id}'"
                ))
            })?;

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;

        let nome_efetivo = if !nome_rede.trim().is_empty() {
            nome_rede.trim().to_string()
        } else {
            conflito.nome_remoto.clone()
        };

        let slug = slug_pasta(&nome_efetivo);

        let resultado = match escolha {
            "pasta_separada" => {
                let cfg_atual = self.cfg.read().unwrap_or_else(|e| e.into_inner()).clone();
                let pasta_rede = workspace::proximo_caminho_livre_em(
                    &self.pasta_atelier,
                    &format!("{slug}-rede"),
                    &cfg_atual,
                );
                let caminho_str = pasta_rede.to_string_lossy().to_string();
                workspace::preparar(&caminho_str).map_err(|e| ErroRede::Io(e.to_string()))?;
                inicializar_banco_com_workspace_id(&caminho_str, workspace_id, &dev)?;

                let nome_final = format!("{nome_efetivo} (rede)");
                {
                    let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                    cfg.acrescentar(&nome_final, &caminho_str)
                        .map_err(|e| ErroRede::Io(e.to_string()))?;
                    workspace::salvar_em(&self.caminho_config(), &cfg)
                        .map_err(|e| ErroRede::Io(e.to_string()))?;
                }

                ResultadoResolverConflito {
                    workspace_id: workspace_id.to_string(),
                    escolha: escolha.to_string(),
                    nome_workspace: nome_final,
                    caminho_rede: caminho_str,
                    caminho_arquivado: None,
                }
            }
            "arquivar_local" => {
                let caminho_local = conflito.caminho_local.clone();
                let dir_arquivadas = self.pasta_atelier.join("bancadas-arquivadas");
                std::fs::create_dir_all(&dir_arquivadas)?;
                let ts = agora_unix_secs();
                let destino_arq = proximo_caminho_livre(&dir_arquivadas, &format!("{slug}-{ts}"));
                let destino_arq_str = destino_arq.to_string_lossy().to_string();

                let origem_path = Path::new(&caminho_local);
                if origem_path.exists() {
                    // A8: APENAS rename atômico — NUNCA cópia + remove_dir_all em bancada viva!
                    std::fs::rename(origem_path, &destino_arq).map_err(|e| {
                        ErroRede::Io(format!(
                            "não foi possível arquivar a pasta local atomicamente (ela pode estar aberta em outra janela ou em uso pelo banco SQLite); feche a bancada antes de arquivar — nenhum dado foi apagado ({e})"
                        ))
                    })?;
                }

                workspace::preparar(&caminho_local).map_err(|e| ErroRede::Io(e.to_string()))?;
                inicializar_banco_com_workspace_id(&caminho_local, workspace_id, &dev)?;

                {
                    let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(b) = cfg
                        .workspaces
                        .iter_mut()
                        .find(|b| workspace::mesmo_caminho(&b.caminho, &caminho_local))
                    {
                        b.nome = nome_efetivo.clone();
                    } else {
                        cfg.acrescentar(&nome_efetivo, &caminho_local)
                            .map_err(|e| ErroRede::Io(e.to_string()))?;
                    }
                    workspace::salvar_em(&self.caminho_config(), &cfg)
                        .map_err(|e| ErroRede::Io(e.to_string()))?;
                }

                ResultadoResolverConflito {
                    workspace_id: workspace_id.to_string(),
                    escolha: escolha.to_string(),
                    nome_workspace: nome_efetivo,
                    caminho_rede: caminho_local,
                    caminho_arquivado: Some(destino_arq_str),
                }
            }
            _ => unreachable!(),
        };

        cat.remover_conflito_workspace(workspace_id)?;

        // Atualiza o watcher ativo e dispara troca de watermarks P1 para a bancada recém-conciliada.
        self.sincronizar_workspaces_watcher();
        self.notificar_watermarks_workspace(workspace_id);

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "conflito_resolvido",
            "bancada_id": workspace_id,
            "escolha": escolha,
        }));

        Ok(resultado)
    }

    // ---------- Selective Sync por máquina (v0.5.2) ----------

    fn mutar_config_sincronizada<F>(&self, f: F) -> ResRede<()>
    where
        F: Fn(&mut Config),
    {
        let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
        let mesmo_arc = Arc::ptr_eq(&self.cfg, &cfg_arc);
        {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            f(&mut cfg);
            if mesmo_arc {
                workspace::salvar_em(&caminho_cfg, &cfg).map_err(|e| ErroRede::Io(e.to_string()))?;
            }
        }
        if !mesmo_arc {
            let mut cfg_est = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
            f(&mut cfg_est);
            workspace::salvar_em(&caminho_cfg, &cfg_est)
                .map_err(|e| ErroRede::Io(e.to_string()))?;
        }
        Ok(())
    }

    /// Materializa a lista explícita de `bancada_id`s atualmente habilitados quando
    /// `bancadas_sincronizadas` ainda era `None` (modo legado), excluindo bancadas ocultas.
    fn coletar_ids_habilitados_base(&self, cat_opt: Option<&CatalogoDono>) -> Vec<String> {
        let (workspaces_cfg, cfg_rede) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (cfg.workspaces.clone(), cfg.preferencias.rede.clone())
        };
        if let Some(ids) = cfg_rede.workspaces_sincronizados {
            return ids;
        }
        let mut conjunto: BTreeSet<String> = BTreeSet::new();
        if let Some(cat) = cat_opt
            && let Ok(lista) = cat.obter_ou_listar_workspaces_sync()
        {
            for b in lista {
                let bid = b.workspace_id.trim();
                if !bid.is_empty() && !cfg_rede.workspaces_ocultos.iter().any(|o| o == bid) {
                    conjunto.insert(bid.to_string());
                }
            }
        }
        for b in &workspaces_cfg {
            if let Some(bid) = ler_workspace_id_existente(&b.caminho)
                && !eh_workspace_somente_local(&b.caminho)
                && !cfg_rede.workspaces_ocultos.iter().any(|o| o == &bid)
            {
                conjunto.insert(bid);
            }
        }
        conjunto.into_iter().collect()
    }

    /// Para imediatamente toda atividade de sincronização, watcher, fila de carga, staging
    /// e estado em voo de uma bancada nesta máquina (sem jamais tocar no catálogo da rede).
    fn limpar_estado_sync_workspace(&self, workspace_id: &str) {
        for (pk, _) in self.conexoes_urgentes_companions() {
            self.cancelar_recursos_companion_se(&pk, |wid| wid == workspace_id);
        }
        // envios de anexo de celulares desconectados também caem (não dependem de conexão ativa)
        self.companion.descartar_uploads_do_workspace(workspace_id);
        self.estado_rede_notify.notify_one();
        self.sincronizar_workspaces_watcher();
        {
            let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
            fila.cancelar_workspace(workspace_id);
        }
        limpar_staging_workspace(&self.pasta_atelier, workspace_id);
        {
            self.ultimo_seq_em_voo
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, bid), _| bid != workspace_id);
            self.watermarks_pedidos_em_aberto
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, bid)| bid != workspace_id);
            self.cofre_seq_em_voo
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, bid), _| bid != workspace_id);
            self.cofre_watermarks_pedidos_em_aberto
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(_, bid)| bid != workspace_id);
            self.fronteira_p1
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remover_workspace(workspace_id);
        }
    }

    /// Consulta `(caminho_local, nova_ativa_se_era_ativa)` antes de uma remoção local de bancada,
    /// permitindo que a camada HTTP (`Estado`) libere handles SQLite antes de `remove_dir_all`.
    pub fn alvo_remocao_local(&self, workspace_id: &str) -> Option<(String, Option<String>)> {
        let bid = workspace_id.trim();
        if bid.is_empty() {
            return None;
        }
        let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        if cfg.workspaces.len() <= 1 {
            return None;
        }
        let alvo = cfg
            .workspaces
            .iter()
            .find(|b| ler_workspace_id_existente(&b.caminho).as_deref() == Some(bid))?;
        let era_ativa = cfg
            .ativa
            .as_deref()
            .is_some_and(|a| workspace::mesmo_caminho(a, &alvo.caminho));
        let nova_ativa = if era_ativa {
            cfg.workspaces
                .iter()
                .find(|b| !workspace::mesmo_caminho(&b.caminho, &alvo.caminho))
                .map(|b| b.caminho.clone())
        } else {
            None
        };
        Some((alvo.caminho.clone(), nova_ativa))
    }

    /// Garante a chave de canal `K_canal` do canal `canal_uuid` (escopo `"canal:<uuid>"`),
    /// devolvendo a versão vigente no log assinado.
    ///
    /// - Já existe no anel **e** no log assinado: devolve a versão vigente do log.
    /// - Consta no log mas a chave ainda não chegou ao anel: erro (aguarde o `CatalogoSync`), nunca
    ///   cria uma `v = 1` paralela por cima de uma versão já autorizada.
    /// - Ausente: exige rede `ativa`/`pausada` e este nó `Par` admin ativo; gera `K_canal_v1`
    ///   (CSPRNG 256 bits), sela HPKE para `R_pub` + todos os `Par` ativos, anexa `Rotacionar`
    ///   assinado com `chave_versao` e hashes dos envelopes, grava chaveiro ANTES do catálogo e
    ///   atualiza `catalogo_canais`. Devolve `1`.
    pub fn garantir_chave_canal(&self, canal_uuid: &str) -> ResRede<u32> {
        self.garantir_chave_canal_interno(canal_uuid, true)
            .map(|(versao, _)| versao)
    }

    /// Como [`Self::garantir_chave_canal`], devolvendo também se uma `K_canal_v1` foi criada agora.
    fn garantir_chave_canal_interno(
        &self,
        canal_uuid: &str,
        notificar: bool,
    ) -> ResRede<(u32, bool)> {
        let id = validar_id_canal(canal_uuid)?;
        let _barreira = self
            .barreira_canais
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let estado_rede = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado_rede != "ativa" && estado_rede != "pausada" {
            return Err(ErroRede::Invalido(
                "ative ou crie a Rede Pessoal antes de criar chaves de canal".into(),
            ));
        }
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Err(ErroRede::Invalido(
                "Rede Pessoal não inicializada neste dispositivo".into(),
            ));
        }
        let mut cat = CatalogoDono::abrir(&caminho_cat)?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("Rede Pessoal não inicializada neste dispositivo".into())
        })?;
        let mut anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| {
                ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
            })?;
        let estado_atual = cat.reconstruir_estado_atual()?;
        let escopo = format!("{PREFIXO_ESCOPO_CANAL}{id}");
        let agora_secs = agora_unix_secs();

        if let Some(&v_log) = estado_atual.chave_versao_vigente.get(&escopo) {
            let v_anel = anel.k_canal_vigente(id).map(|(v, _)| v).unwrap_or(0);
            if v_anel >= v_log {
                let _ = cat.sincronizar_canais_com_estado(&estado_atual, agora_secs);
                return Ok((v_log, false));
            }
            return Err(ErroRede::ChaveiroIndisponivel(format!(
                "K_canal v{v_log} do canal '{id}' consta no log assinado, mas ainda não chegou a este dispositivo; aguarde a sincronização do catálogo"
            )));
        }

        let proprio_pub = anel.device_ed25519_pub();
        if !estado_atual.eh_admin_ativo(&proprio_pub) {
            return Err(ErroRede::NaoAutorizado(
                "apenas um dispositivo Par administrador ativo pode criar chaves de canal".into(),
            ));
        }

        let anel_anterior = anel.clone();
        // Uma `v1` local sem rastro no log (ex.: tentativa anterior revertida) é reaproveitada;
        // nunca circulou, pois só o log autoriza envelopes.
        let k_v1: [u8; 32] = match anel.k_canal_versao(id, 1) {
            Some(k) => *k,
            None => {
                let nova = ChaveSimetrica::gerar_aleatoria()?;
                let bytes = *nova.as_bytes();
                anel.k_canal
                    .entry(id.to_string())
                    .or_default()
                    .insert(1, bytes);
                bytes
            }
        };

        let pares_ativos: Vec<RegistroDispositivo> = estado_atual
            .dispositivos
            .values()
            .filter(|r| r.status == EstadoDispositivo::Ativo)
            .cloned()
            .collect();
        let mut envelopes = Vec::new();
        selar_para_destinatarios(
            &mut envelopes,
            &escopo,
            1,
            TipoChave::Canal,
            &k_v1,
            &identidade.r_pub,
            &pares_ativos,
            |r| r.papel == PapelDispositivo::Par,
        )?;

        let mut nova_chave_versao = BTreeMap::new();
        nova_chave_versao.insert(escopo.clone(), 1);
        let payload_rot = PayloadRotacionar {
            motivo: Some(format!("criar_canal:{id}")),
            nova_chave_versao,
            envelopes_hashes: envelopes.iter().map(|e| e.hash_blake3).collect(),
            envelopes_removidos: Vec::new(),
            substituir_envelopes: false,
        };
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let ev = EventoLogDispositivos::criar_rotacionar(
            estado_atual.cabeca_log.seq + 1,
            estado_atual.cabeca_log.hash,
            &payload_rot,
            crate::db::agora(),
            &sk,
        )?;

        // Ordem obrigatória (C2): chaveiro ANTES do catálogo, com rollback do chaveiro.
        self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
        let estado_novo =
            match cat.anexar_evento_com_envelopes_e_workspaces(&ev, &envelopes, &[], agora_secs) {
                Ok(st) => st,
                Err(e) => {
                    let _ = self.chaveiro.guardar_anel(&identidade.dono_id, &anel_anterior);
                    return Err(e);
                }
            };
        let _ = cat.sincronizar_canais_com_estado(&estado_novo, agora_secs);
        drop(cat);
        self.invalidar_cache_seguranca_carga();
        if notificar {
            self.notificar_catalogo_broadcast(None);
        }
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "canal_chave_criada",
            "canal_uuid": id,
            "chave_versao": 1,
        }));
        Ok((1, true))
    }

    /// Semeia `K_canal_v1` de `geral` e `diretorio` ausentes no log assinado (upgrade v0.5.3).
    ///
    /// Com `somente_lider = true` (arranque) só age se este nó for o admin líder determinístico
    /// (menor `seq` de `Delegar` entre os admins ativos); com `false` (após o `CatalogoSync`
    /// convergir) qualquer `Par` admin ativo semeia o que ainda faltar — a criação concorrente de
    /// `v = 1` é fundida sem suspensão (CRÍTICO 1.1). Devolve `true` se criou alguma chave.
    fn semear_canais_padrao(&self, somente_lider: bool, notificar: bool) -> ResRede<bool> {
        let estado_rede = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado_rede != "ativa" && estado_rede != "pausada" {
            return Ok(false);
        }
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(false);
        }
        let ausentes: Vec<&str> = {
            let cat = CatalogoDono::abrir(&caminho_cat)?;
            let Some(identidade) = cat.obter_identidade()? else {
                return Ok(false);
            };
            let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
                return Ok(false);
            };
            let estado = cat.reconstruir_estado_atual()?;
            let proprio_pub = anel.device_ed25519_pub();
            if !estado.eh_admin_ativo(&proprio_pub) {
                return Ok(false);
            }
            if somente_lider {
                let eventos = cat.listar_log_dispositivos()?;
                if admin_lider_deterministico(&eventos, &estado) != Some(proprio_pub) {
                    return Ok(false);
                }
            }
            CANAIS_PADRAO
                .into_iter()
                .filter(|cid| {
                    !estado
                        .chave_versao_vigente
                        .contains_key(&format!("{PREFIXO_ESCOPO_CANAL}{cid}"))
                })
                .collect()
        };
        let mut criou = false;
        for cid in ausentes {
            match self.garantir_chave_canal_interno(cid, notificar) {
                Ok((_, true)) => criou = true,
                Ok(_) => {}
                Err(e) => {
                    eprintln!("[atelier-rede] aviso: falha semeando K_canal de '{cid}': {e}");
                }
            }
        }
        Ok(criou)
    }

    /// Reparo pós-revogação de par v0.5.3: uma revogação legada (`substituir_envelopes: true` sem
    /// conhecer canais) zera os envelopes vigentes de `canal:*` sem rotacionar a chave, que o
    /// revogado conhecia. O admin líder detecta canais do anel sem envelope vigente no log e os
    /// rotaciona (`v + 1`, CSPRNG), re-selando também as versões históricas para `R_pub` + `Par`
    /// ativos num único `Rotacionar`. Só o líder age, para não criar duas `v + 1` concorrentes.
    fn reparar_canais_sem_envelope(&self, notificar: bool) -> ResRede<bool> {
        let _barreira = self
            .barreira_canais
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(false);
        }
        let mut cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(false);
        };
        let Some(mut anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(false);
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        if !estado.eh_admin_ativo(&proprio_pub) {
            return Ok(false);
        }
        let eventos = cat.listar_log_dispositivos()?;
        if admin_lider_deterministico(&eventos, &estado) != Some(proprio_pub) {
            return Ok(false);
        }
        let orfaos = canais_sem_envelope_vigente(&cat, &estado, &anel)?;
        if orfaos.is_empty() {
            return Ok(false);
        }

        let anel_anterior = anel.clone();
        let pares_ativos: Vec<RegistroDispositivo> = estado
            .dispositivos
            .values()
            .filter(|r| r.status == EstadoDispositivo::Ativo)
            .cloned()
            .collect();
        let mut novas_versoes: BTreeMap<String, u32> = BTreeMap::new();
        let mut envelopes: Vec<EnvelopeChave> = Vec::new();
        for cid in &orfaos {
            let escopo = format!("{PREFIXO_ESCOPO_CANAL}{cid}");
            let v_novo = prox_versao_escopo(&estado, anel.k_canal.get(cid), &escopo)?;
            let nova = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_canal
                .entry(cid.clone())
                .or_default()
                .insert(v_novo, *nova.as_bytes());
            novas_versoes.insert(escopo.clone(), v_novo);
            if let Some(mapa) = anel.k_canal.get(cid) {
                for (&v_hist, k_hist) in mapa {
                    selar_para_destinatarios(
                        &mut envelopes,
                        &escopo,
                        v_hist,
                        TipoChave::Canal,
                        k_hist,
                        &identidade.r_pub,
                        &pares_ativos,
                        |r| r.papel == PapelDispositivo::Par,
                    )?;
                }
            }
        }

        let payload_rot = PayloadRotacionar {
            motivo: Some("reparar_canais_pos_revogacao_legada".into()),
            nova_chave_versao: novas_versoes,
            envelopes_hashes: envelopes.iter().map(|e| e.hash_blake3).collect(),
            envelopes_removidos: Vec::new(),
            substituir_envelopes: false,
        };
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let ev = EventoLogDispositivos::criar_rotacionar(
            estado.cabeca_log.seq + 1,
            estado.cabeca_log.hash,
            &payload_rot,
            crate::db::agora(),
            &sk,
        )?;
        let agora_secs = agora_unix_secs();
        self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
        let estado_novo =
            match cat.anexar_evento_com_envelopes_e_workspaces(&ev, &envelopes, &[], agora_secs) {
                Ok(st) => st,
                Err(e) => {
                    let _ = self.chaveiro.guardar_anel(&identidade.dono_id, &anel_anterior);
                    return Err(e);
                }
            };
        let _ = cat.sincronizar_canais_com_estado(&estado_novo, agora_secs);
        drop(cat);
        self.invalidar_cache_seguranca_carga();
        if notificar {
            self.notificar_catalogo_broadcast(None);
        }
        Ok(true)
    }

    /// Publica explicitamente uma bancada local na Rede Pessoal (`POST /api/rede/bancadas/publicar`).
    ///
    /// Exige rede ativa ou pausada e dispositivo local `admin` ativo (rejeita Companion/Librarian).
    /// Se a bancada já estiver no catálogo, apenas habilita em `bancadas_sincronizadas` e garante
    /// watcher/sync. Se ainda não estiver, gera `K_bancada_v1` e `K_cofre_sync_v1` (CSPRNG),
    /// sela envelopes HPKE (`K_cofre_sync` somente para `Par`es + `R_pub`), anexa `Rotacionar`,
    /// grava chaveiro ANTES do catálogo, atualiza `config.toml` e dispara sync aos pares.
    pub fn publicar_workspace_local(&self, caminho_ou_nome: &str) -> ResRede<WorkspaceRedeUi> {
        let alvo = caminho_ou_nome.trim();
        if alvo.is_empty() {
            return Err(ErroRede::Invalido(
                "informe o caminho, nome ou ID da bancada local a publicar".into(),
            ));
        }

        let (estado_rede, workspaces_cfg, ocultas_cfg) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                cfg.preferencias.rede.estado.clone(),
                cfg.workspaces.clone(),
                cfg.preferencias.rede.workspaces_ocultos.clone(),
            )
        };
        if estado_rede != "ativa" && estado_rede != "pausada" {
            return Err(ErroRede::Invalido(
                "ative ou crie a Rede Pessoal antes de publicar uma bancada".into(),
            ));
        }

        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Err(ErroRede::Invalido(
                "Rede Pessoal não inicializada neste dispositivo".into(),
            ));
        }
        let mut cat = CatalogoDono::abrir(&caminho_cat)?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("Rede Pessoal não inicializada neste dispositivo".into())
        })?;
        let mut anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| {
                ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
            })?;

        let estado_atual = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        if !estado_atual.eh_admin_ativo(&proprio_pub) {
            return Err(ErroRede::NaoAutorizado(
                "apenas um dispositivo Par administrador ativo pode publicar bancadas na rede"
                    .into(),
            ));
        }

        let banc_local = workspaces_cfg
            .iter()
            .find(|b| {
                workspace::mesmo_caminho(&b.caminho, alvo)
                    || b.nome.eq_ignore_ascii_case(alvo)
                    || ler_workspace_id_existente(&b.caminho).as_deref() == Some(alvo)
            })
            .cloned()
            .ok_or_else(|| {
                ErroRede::Invalido(format!("workspace local '{alvo}' não encontrado no config.toml"))
            })?;

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let bid = obter_ou_garantir_workspace_id(&banc_local.caminho, &dev)?.ok_or_else(|| {
            ErroRede::Invalido(format!(
                "não foi possível inicializar o identificador da bancada '{}'",
                banc_local.nome
            ))
        })?;

        if ocultas_cfg.iter().any(|o| o == &bid) {
            return Err(ErroRede::Invalido(
                "esta bancada está marcada como privada/oculta neste computador; desmarque antes de publicar na rede"
                    .into(),
            ));
        }

        marcar_workspace_somente_local(&banc_local.caminho, &dev, false)?;
        match crate::db::abrir_conexao_sync(&workspace::banco_da(&banc_local.caminho), &dev) {
            Ok(conn_b) => garantir_semente_p1_sync(&conn_b, &dev, &banc_local.caminho),
            Err(e) => eprintln!(
                "[atelier-sync] aviso: falha abrindo '{}' para semear sync_ops: {e}",
                banc_local.caminho
            ),
        }

        let ja_na_rede = cat
            .listar_workspaces()?
            .iter()
            .any(|b| b.workspace_id == bid);

        if !ja_na_rede {
            let anel_anterior = anel.clone();
            let k_banc = ChaveSimetrica::gerar_aleatoria()?;
            let k_cofre = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_workspace
                .entry(bid.clone())
                .or_default()
                .insert(1, *k_banc.as_bytes());
            anel.k_cofre_sync
                .entry(bid.clone())
                .or_default()
                .insert(1, *k_cofre.as_bytes());

            let sobreviventes: Vec<RegistroDispositivo> = estado_atual
                .dispositivos
                .values()
                .filter(|r| r.status == EstadoDispositivo::Ativo)
                .cloned()
                .collect();

            let escopo_banc = crate::contratos_v1::escopo_workspace(&bid);
            let escopo_cofre = crate::contratos_v1::escopo_cofre(&bid);
            let mut envelopes = Vec::new();
            selar_para_destinatarios(
                &mut envelopes,
                &escopo_banc,
                1,
                TipoChave::Workspace,
                k_banc.as_bytes(),
                &identidade.r_pub,
                &sobreviventes,
                |r| r.papel == PapelDispositivo::Par,
            )?;
            selar_para_destinatarios(
                &mut envelopes,
                &escopo_cofre,
                1,
                TipoChave::CofreSync,
                k_cofre.as_bytes(),
                &identidade.r_pub,
                &sobreviventes,
                |r| r.papel == PapelDispositivo::Par,
            )?;

            let mut nova_chave_versao = BTreeMap::new();
            nova_chave_versao.insert(escopo_banc, 1);
            nova_chave_versao.insert(escopo_cofre, 1);

            let payload_rot = PayloadRotacionar {
                motivo: Some(format!("publicar_bancada:{bid}")),
                nova_chave_versao,
                envelopes_hashes: envelopes.iter().map(|e| e.hash_blake3).collect(),
                envelopes_removidos: Vec::new(),
                substituir_envelopes: false,
            };
            let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
            let agora_iso = crate::db::agora();
            let ev = EventoLogDispositivos::criar_rotacionar(
                estado_atual.cabeca_log.seq + 1,
                estado_atual.cabeca_log.hash,
                &payload_rot,
                &agora_iso,
                &sk,
            )?;
            let nova_banc = WorkspaceCatalogo {
                workspace_id: bid.clone(),
                nome: banc_local.nome.clone(),
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                atualizado_em: agora_iso,
                metadados_json: "{}".into(),
            };

            // Ordem obrigatória (C2): grava anel no chaveiro ANTES do commit no catálogo.
            self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
            if let Err(e) = cat.anexar_evento_com_envelopes_e_workspaces(
                &ev,
                &envelopes,
                &[nova_banc],
                agora_unix_secs(),
            ) {
                let _ = self.chaveiro.guardar_anel(&identidade.dono_id, &anel_anterior);
                return Err(e);
            }
            self.invalidar_cache_seguranca_carga();
        }
        drop(cat);

        // Se `bancadas_sincronizadas` estiver em modo explícito (`Some`), inclui `bid`.
        let bid_cfg = bid.clone();
        self.mutar_config_sincronizada(move |cfg| {
            if let Some(ref mut ids) = cfg.preferencias.rede.workspaces_sincronizados
                && !ids.iter().any(|id| id == &bid_cfg)
            {
                ids.push(bid_cfg.clone());
            }
        })?;

        self.sincronizar_workspaces_watcher();
        self.notificar_catalogo_broadcast(None);
        self.notificar_watermarks_workspace(&bid);
        self.notificar_workspace_sujo(&bid);
        if Path::new(&banc_local.caminho)
            .join(crate::cofre::ARQUIVO)
            .exists()
        {
            self.notificar_cofre_sujo(Path::new(&banc_local.caminho));
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "bancada_id": bid,
        }));

        let estado_ui = self.estado_atual()?;
        estado_ui
            .workspaces_rede
            .into_iter()
            .find(|b| b.workspace_id == bid)
            .ok_or_else(|| {
                ErroRede::Invalido(format!(
                    "bancada '{bid}' publicada, mas não localizada no estado atual"
                ))
            })
    }

    /// Liga ou desliga a sincronização de uma bancada **exclusivamente nesta máquina**
    /// (`POST /api/rede/bancadas/sincronizacao`).
    ///
    /// **Regra de ouro:** desligar (`sincronizar = false`) — com ou sem `remover_local = true` —
    /// **NUNCA** apaga a bancada de `catalogo_bancadas` nem emite tombstone para os outros PCs.
    pub fn alterar_sincronizacao_workspace(
        &self,
        workspace_id: &str,
        sincronizar: bool,
        remover_local: bool,
    ) -> ResRede<EstadoRedeUi> {
        let bid = workspace_id.trim();
        if bid.is_empty() {
            return Err(ErroRede::Invalido("bancada_id vazio".into()));
        }

        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Err(ErroRede::Invalido(
                "Rede Pessoal não inicializada neste dispositivo".into(),
            ));
        }
        let cat = CatalogoDono::abrir(&caminho_cat)?;
        if cat.obter_identidade()?.is_none() {
            return Err(ErroRede::Invalido(
                "Rede Pessoal não inicializada neste dispositivo".into(),
            ));
        }

        if sincronizar {
            let esta_oculta = {
                let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
                cfg.preferencias
                    .rede
                    .workspaces_ocultos
                    .iter()
                    .any(|o| o == bid)
            };
            if esta_oculta {
                return Err(ErroRede::Invalido(
                    "esta bancada está marcada como privada/oculta neste computador; desmarque antes de sincronizar"
                        .into(),
                ));
            }

            let workspaces_cat = cat.obter_ou_listar_workspaces_sync()?;
            if !workspaces_cat.iter().any(|b| b.workspace_id == bid) {
                return Err(ErroRede::Invalido(format!(
                    "bancada '{bid}' não está na rede; publique-a primeiro"
                )));
            }

            let mut nova_lista = self.coletar_ids_habilitados_base(Some(&cat));
            if !nova_lista.iter().any(|id| id == bid) {
                nova_lista.push(bid.to_string());
            }
            self.mutar_config_sincronizada(move |cfg| {
                cfg.preferencias.rede.workspaces_sincronizados = Some(nova_lista.clone());
            })?;

            let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
                .map_err(|e| ErroRede::Io(e.to_string()))?;

            // Se já existia localmente com a flag `rede_somente_local = 1`, desmarca agora.
            if let Some(caminho_existente) = self.localizar_caminho_workspace_por_id(bid) {
                let _ = marcar_workspace_somente_local(&caminho_existente, &dev, false);
                if let Ok(conn_b) =
                    crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho_existente), &dev)
                {
                    garantir_semente_p1_sync(&conn_b, &dev, &caminho_existente);
                }
            }

            // Concilia com o `config.toml` (cria pasta local ou registra conflito sem merge cego).
            let ativa_antes = self.ativa_atual();
            let conc = {
                let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
                let mesmo_arc = Arc::ptr_eq(&self.cfg, &cfg_arc);
                let (res_conc, bancs_pos) = {
                    let mut cfg_guard = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                    let r = conciliar_workspaces_com_config(
                        &self.pasta_atelier,
                        &mut cfg_guard,
                        &cat,
                        &workspaces_cat,
                        &dev,
                    )?;
                    if r.config_mudou && caminho_cfg != self.pasta_atelier.join("config.toml") {
                        workspace::salvar_em(&caminho_cfg, &cfg_guard)
                            .map_err(|e| ErroRede::Io(e.to_string()))?;
                    }
                    let bs = cfg_guard.workspaces.clone();
                    (r, bs)
                };
                if !mesmo_arc && res_conc.config_mudou {
                    let mut cfg_est = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
                    cfg_est.workspaces = bancs_pos;
                    workspace::salvar_em(&caminho_cfg, &cfg_est)
                        .map_err(|e| ErroRede::Io(e.to_string()))?;
                }
                res_conc
            };
            drop(cat);

            if !conc.workspaces_criados.is_empty() {
                crate::conversa::chat::workspaces_mudaram();
            }

            // Limpa eventual marcação anterior de ausência e ativa watcher + sync P1/Cofre/P2.
            self.fronteira_p1
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remover_workspace(bid);
            self.sincronizar_workspaces_watcher();
            self.notificar_catalogo_broadcast(None);
            self.notificar_watermarks_workspace(bid);
            let _ = self.enfileirar_p2_pendentes_workspace(bid);

            if !conc.conflitos_detectados.is_empty() {
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "conflito_bancada",
                    "quantidade": conc.conflitos_detectados.len(),
                }));
            }
            if !conc.workspaces_criados.is_empty() || !conc.workspaces_renomeados.is_empty() {
                // Só `{"acao":"workspace_ativo"}` quando a ativa trocou de fato; senão o frontend
                // recarregaria o workspace à toa (e a janela ficava vazia).
                if Self::ativa_mudou(&ativa_antes, &self.ativa_atual()) {
                    self.emitir_tela(json!({ "acao": "workspace_ativo" }));
                } else {
                    self.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "bancadas_mudaram",
                        "criadas": conc.workspaces_criados.len(),
                        "renomeadas": conc.workspaces_renomeados.len(),
                    }));
                }
            }
            self.emitir_tela(json!({ "acao": "mudou" }));
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "estado_mudou",
                "bancada_id": bid,
            }));

            return self.estado_atual();
        }

        // Ramo `sincronizar == false`:
        // Se `remover_local == true`, valida TUDO antes de mutar qualquer estado.
        let alvo_remover: Option<String> = if remover_local {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            if let Some(b) = cfg
                .workspaces
                .iter()
                .find(|b| ler_workspace_id_existente(&b.caminho).as_deref() == Some(bid))
            {
                if cfg.workspaces.len() <= 1 {
                    return Err(ErroRede::Invalido(
                        "Mantenha ao menos uma bancada neste computador antes de remover esta"
                            .into(),
                    ));
                }
                validar_caminho_remocao_local(&self.pasta_atelier, &b.caminho)?;
                Some(b.caminho.clone())
            } else {
                None
            }
        } else {
            None
        };

        let mut nova_lista = self.coletar_ids_habilitados_base(Some(&cat));
        nova_lista.retain(|id| id != bid);
        let _ = cat.remover_conflito_workspace(bid);
        drop(cat);

        // 1. Persiste a remoção da bancada em `bancadas_sincronizadas` (sem jamais tocar em `catalogo_bancadas`).
        self.mutar_config_sincronizada(move |cfg| {
            cfg.preferencias.rede.workspaces_sincronizados = Some(nova_lista.clone());
        })?;

        // 2. Para watcher, cancela FilaCarga, limpa staging e reservas em voo desta bancada.
        self.limpar_estado_sync_workspace(bid);

        // 3. Se `remover_local == true` e a pasta existe localmente: remove do disco com segurança e do `config.toml`.
        let mut removeu_do_config = false;
        let ativa_antes_remocao = self.ativa_atual();
        if let Some(ref caminho_alvo) = alvo_remover {
            let path_alvo = Path::new(caminho_alvo);
            if path_alvo.exists() {
                let meta = std::fs::symlink_metadata(path_alvo).map_err(|e| {
                    ErroRede::Io(format!(
                        "falha ao inspecionar pasta local '{}': {e}",
                        path_alvo.display()
                    ))
                })?;
                if meta.file_type().is_symlink() {
                    return Err(ErroRede::Invalido(
                        "recusado: o caminho do workspace é um link simbólico".into(),
                    ));
                }
                std::fs::remove_dir_all(path_alvo).map_err(|e| {
                    ErroRede::Io(format!(
                        "não foi possível remover a pasta local '{}' (feche arquivos ou janelas usando esta bancada): {e}",
                        path_alvo.display()
                    ))
                })?;
            }

            let cam_rem = caminho_alvo.clone();
            self.mutar_config_sincronizada(move |cfg| {
                cfg.workspaces
                    .retain(|b| !workspace::mesmo_caminho(&b.caminho, &cam_rem));
                if cfg
                    .ativa
                    .as_deref()
                    .is_some_and(|a| workspace::mesmo_caminho(a, &cam_rem))
                {
                    cfg.ativa = cfg.workspaces.first().map(|b| b.caminho.clone());
                }
            })?;
            crate::conversa::chat::workspaces_mudaram();
            removeu_do_config = true;
        }

        // 4. Avisa os outros PCs o novo `minhas_bancadas_ativas` (agora sem `bid`).
        self.notificar_catalogo_broadcast(None);

        if removeu_do_config {
            if Self::ativa_mudou(&ativa_antes_remocao, &self.ativa_atual()) {
                self.emitir_tela(json!({ "acao": "workspace_ativo" }));
            } else {
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "bancadas_mudaram",
                }));
            }
        }
        self.emitir_tela(json!({ "acao": "mudou" }));
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "bancada_id": bid,
        }));

        self.estado_atual()
    }

    /// Marca ou desmarca uma bancada como **"Privada / oculta neste PC"**
    /// (`POST /api/rede/bancadas/ocultar`).
    ///
    /// Uma bancada marcada como oculta **nunca** é publicada nem sincronizada na rede.
    pub fn definir_workspace_oculto(
        &self,
        workspace_id: &str,
        oculta: bool,
    ) -> ResRede<EstadoRedeUi> {
        let bid = workspace_id.trim();
        if bid.is_empty() {
            return Err(ErroRede::Invalido("bancada_id vazio".into()));
        }

        let bid_owned = bid.to_string();
        self.mutar_config_sincronizada(move |cfg| {
            if oculta {
                if !cfg
                    .preferencias
                    .rede
                    .workspaces_ocultos
                    .iter()
                    .any(|o| o == &bid_owned)
                {
                    cfg.preferencias.rede.workspaces_ocultos.push(bid_owned.clone());
                }
                if let Some(ref mut ids) = cfg.preferencias.rede.workspaces_sincronizados {
                    ids.retain(|id| id != &bid_owned);
                }
            } else {
                cfg.preferencias
                    .rede
                    .workspaces_ocultos
                    .retain(|o| o != &bid_owned);
            }
        })?;

        if oculta {
            if let Some(caminho_local) = self.localizar_caminho_workspace_por_id(bid)
                && let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            {
                let _ = marcar_workspace_somente_local(&caminho_local, &dev, true);
            }
            if self.caminho_catalogo().exists()
                && let Ok(cat) = CatalogoDono::abrir(&self.caminho_catalogo())
            {
                let _ = cat.remover_conflito_workspace(bid);
            }
            self.limpar_estado_sync_workspace(bid);
            self.notificar_catalogo_broadcast(None);
        } else {
            self.sincronizar_workspaces_watcher();
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "bancada_id": bid,
        }));

        self.estado_atual()
    }

    /// Proteção chamada por `DELETE /api/bancadas` (`core/src/api.rs`): remove `bancada_id` de
    /// `bancadas_sincronizadas` (convertendo `None` → lista explícita sem ela) para que o próximo
    /// `CatalogoSync` **NUNCA** recrie a bancada removida pelo usuário nesta máquina.
    ///
    /// Quando a pasta já sumiu/está vazia (`ler_bancada_id_existente` não acha o id), cai no
    /// fallback [`Self::bancada_id_removida_por_nome`]: casa a última pasta do `caminho` com o
    /// nome de uma bancada de `catalogo_bancadas` (match único) para ainda gravar a remoção.
    pub fn desativar_workspace_se_ativo(&self, caminho: &str) {
        let cat_opt = if self.caminho_catalogo().exists() {
            CatalogoDono::abrir(&self.caminho_catalogo()).ok()
        } else {
            None
        };
        let Some(bid) = ler_workspace_id_existente(caminho).or_else(|| {
            cat_opt
                .as_ref()
                .and_then(|c| self.workspace_id_removida_por_nome(c, caminho))
        }) else {
            return;
        };
        let deve_gravar = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado != "desligada"
                || cfg.preferencias.rede.workspaces_sincronizados.is_some()
                || cat_opt
                    .as_ref()
                    .and_then(|c| c.obter_identidade().ok().flatten())
                    .is_some()
        };
        if !deve_gravar {
            return;
        }

        let mut nova_lista = self.coletar_ids_habilitados_base(cat_opt.as_ref());
        nova_lista.retain(|id| id != &bid);
        if let Some(ref cat) = cat_opt {
            let _ = cat.remover_conflito_workspace(&bid);
        }
        drop(cat_opt);

        let _ = self.mutar_config_sincronizada(move |cfg| {
            cfg.preferencias.rede.workspaces_sincronizados = Some(nova_lista.clone());
        });

        self.limpar_estado_sync_workspace(&bid);
        self.notificar_catalogo_broadcast(None);
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "estado_mudou",
            "bancada_id": bid,
        }));
    }

    /// Fallback de [`Self::desativar_bancada_se_ativa`]: acha o `bancada_id` de uma bancada cuja
    /// pasta não tem mais `sync_meta` comparando a última pasta de `caminho` com o nome (ou o slug
    /// do nome) das bancadas de `catalogo_bancadas`.
    ///
    /// Só devolve quando há **exatamente um** match e esse id **não** pertence a outra bancada
    /// local ainda configurada (senão pararíamos de sincronizar a bancada errada).
    fn workspace_id_removida_por_nome(&self, cat: &CatalogoDono, caminho: &str) -> Option<String> {
        let ultima = Path::new(caminho.trim_end_matches(['/', '\\']))
            .file_name()?
            .to_string_lossy()
            .to_string();
        if ultima.trim().is_empty() {
            return None;
        }
        let slug_ultima = slug_pasta(&ultima);
        let mut candidatos: Vec<String> = cat
            .listar_workspaces()
            .ok()?
            .into_iter()
            .filter(|b| {
                let nome = b.nome.trim();
                !b.workspace_id.trim().is_empty()
                    && (nome.eq_ignore_ascii_case(ultima.trim()) || slug_pasta(nome) == slug_ultima)
            })
            .map(|b| b.workspace_id.trim().to_string())
            .collect();
        candidatos.sort();
        candidatos.dedup();
        let [bid] = candidatos.as_slice() else {
            return None;
        };
        let em_uso_por_outra = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.iter().any(|b| {
                !workspace::mesmo_caminho(&b.caminho, caminho)
                    && ler_workspace_id_existente(&b.caminho).as_deref() == Some(bid.as_str())
            })
        };
        if em_uso_por_outra {
            return None;
        }
        Some(bid.clone())
    }

    /// Revoga um dispositivo (por `device_id` ou `device_pub` hex) com invalidação em cascata,
    /// rotação obrigatória de chaves, gravação no chaveiro ANTES do catálogo (C2), manutenção da
    /// versão anterior de `K_rede` em carência (A2), derrubada imediata de conexões ativas e
    /// listagem somente de nomes dos segredos do cofre quando o revogado (ou cascata) era `Par`.
    pub async fn revogar_dispositivo(
        self: &Arc<Self>,
        device_id_ou_pub: &str,
        motivo: Option<String>,
    ) -> ResRede<ResultadoRevogacao> {
        let (identidade, eventos_atuais, mut workspaces_cat, canais_cat) = {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let identidade = cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::Invalido("Rede Pessoal não inicializada neste dispositivo".into())
            })?;
            let eventos_atuais = cat.listar_log_dispositivos()?;
            let workspaces_cat = cat.listar_workspaces()?;
            let canais_cat = cat.listar_canais_catalogo()?;
            (identidade, eventos_atuais, workspaces_cat, canais_cat)
        };
        let mut anel = self
            .chaveiro_carregar_anel_async(identidade.dono_id.clone())
            .await?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;
        let anel_anterior = anel.clone();
        let proprio_pub = anel.device_ed25519_pub();
        let estado_antes = reconstruir_estado(&identidade.raiz_pub, &eventos_atuais)?;

        if !estado_antes.eh_admin_ativo(&proprio_pub) {
            return Err(ErroRede::NaoAutorizado(
                "somente um par com capacidade 'admin' ativo pode revogar dispositivos".into(),
            ));
        }

        let alvo_reg = localizar_dispositivo(&estado_antes, device_id_ou_pub)?.clone();
        if alvo_reg.device_pub == proprio_pub {
            return Err(ErroRede::Invalido(
                "não é possível revogar o próprio dispositivo por esta operação".into(),
            ));
        }
        if alvo_reg.status == EstadoDispositivo::Revogado {
            return Err(ErroRede::DispositivoRevogado(format!(
                "dispositivo '{}' já está revogado",
                alvo_reg.nome
            )));
        }

        let chave_admin = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let agora_iso = crate::db::agora();
        let seq_novo = estado_antes.cabeca_log.seq + 1;
        let hash_ant = estado_antes.cabeca_log.hash;

        let ev_sim = EventoLogDispositivos::criar_revogar(
            seq_novo,
            hash_ant,
            alvo_reg.device_pub,
            &PayloadRevogar {
                envelopes_hashes: vec![[0xAA; 32]],
                ..Default::default()
            },
            &agora_iso,
            &chave_admin,
        )?;
        let mut eventos_sim = eventos_atuais.clone();
        eventos_sim.push(ev_sim);
        let estado_sim = reconstruir_estado(&identidade.raiz_pub, &eventos_sim)?;

        let revogados_em_cascata_pubs: Vec<[u8; 32]> = estado_sim
            .revogados
            .iter()
            .copied()
            .filter(|pk| !estado_antes.revogados.contains(pk) && *pk != alvo_reg.device_pub)
            .collect();

        let sobreviventes: Vec<RegistroDispositivo> = estado_sim
            .dispositivos
            .values()
            .filter(|r| r.status == EstadoDispositivo::Ativo)
            .cloned()
            .collect();

        // Rotaciona todas as chaves operacionais (+1 na versão) mantendo versões anteriores no anel
        // (histórico + período de carência de K_rede — A2).
        let mut novas_versoes: BTreeMap<String, u32> = BTreeMap::new();
        let mut novos_envelopes: Vec<EnvelopeChave> = Vec::new();

        // K_rede
        let v_rede = prox_versao(&estado_antes, &anel.k_rede, "rede")?;
        let nova_k_rede = ChaveSimetrica::gerar_aleatoria()?;
        anel.k_rede.insert(v_rede, *nova_k_rede.as_bytes());
        novas_versoes.insert("rede".into(), v_rede);
        selar_para_destinatarios(
            &mut novos_envelopes,
            "rede",
            v_rede,
            TipoChave::Rede,
            nova_k_rede.as_bytes(),
            &identidade.r_pub,
            &sobreviventes,
            |_| true,
        )?;

        // K_catalogo (R_pub, `par` e `companion` ativos — nunca `librarian`)
        let v_cat = prox_versao(&estado_antes, &anel.k_catalogo, "catalogo_dono")?;
        let nova_k_cat = ChaveSimetrica::gerar_aleatoria()?;
        anel.k_catalogo.insert(v_cat, *nova_k_cat.as_bytes());
        novas_versoes.insert("catalogo_dono".into(), v_cat);
        selar_para_destinatarios(
            &mut novos_envelopes,
            "catalogo_dono",
            v_cat,
            TipoChave::Catalogo,
            nova_k_cat.as_bytes(),
            &identidade.r_pub,
            &sobreviventes,
            |r| matches!(r.papel, PapelDispositivo::Par | PapelDispositivo::Companion),
        )?;

        // K_bancada e K_cofre_sync para todas as bancadas conhecidas
        let autorizadas_por_companion: HashMap<[u8; 32], BTreeSet<String>> = {
            let cat_aut = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let mut mapa = HashMap::new();
            for r in &sobreviventes {
                if r.papel == PapelDispositivo::Companion {
                    let aut: BTreeSet<String> =
                        workspaces_autorizados_para_par(&cat_aut, &estado_antes, r)?
                            .into_iter()
                            .collect();
                    mapa.insert(r.device_pub, aut);
                }
            }
            mapa
        };
        let mut ids_workspace: BTreeSet<String> = workspaces_cat
            .iter()
            .map(|b| b.workspace_id.clone())
            .collect();
        ids_workspace.extend(anel.k_workspace.keys().cloned());
        ids_workspace.extend(anel.k_cofre_sync.keys().cloned());

        for bid in &ids_workspace {
            let escopo_b = crate::contratos_v1::escopo_workspace(&bid);
            let v_b = prox_versao_escopo(&estado_antes, anel.k_workspace.get(bid), &escopo_b)?;
            let nova_kb = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_workspace
                .entry(bid.clone())
                .or_default()
                .insert(v_b, *nova_kb.as_bytes());
            novas_versoes.insert(escopo_b.clone(), v_b);
            // A4: Sela a nova versão `v_b` E todas as versões históricas presentes no anel para
            // `Par` e `Companion` autorizado (nunca `Librarian`, nunca revogados, nunca `K_cofre_sync`),
            // garantindo que qualquer par/companion sincronize ops históricas de autores revogados!
            if let Some(mapa_hist) = anel.k_workspace.get(bid) {
                for (&v_hist, k_hist) in mapa_hist {
                    selar_para_destinatarios(
                        &mut novos_envelopes,
                        &escopo_b,
                        v_hist,
                        TipoChave::Workspace,
                        k_hist,
                        &identidade.r_pub,
                        &sobreviventes,
                        |r| match r.papel {
                            PapelDispositivo::Par => true,
                            PapelDispositivo::Companion => autorizadas_por_companion
                                .get(&r.device_pub)
                                .is_some_and(|s| s.contains(bid)),
                            PapelDispositivo::Librarian => false,
                        },
                    )?;
                }
            }

            let escopo_c = crate::contratos_v1::escopo_cofre(&bid);
            let v_c = prox_versao_escopo(&estado_antes, anel.k_cofre_sync.get(bid), &escopo_c)?;
            let nova_kc = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_cofre_sync
                .entry(bid.clone())
                .or_default()
                .insert(v_c, *nova_kc.as_bytes());
            novas_versoes.insert(escopo_c.clone(), v_c);
            selar_para_destinatarios(
                &mut novos_envelopes,
                &escopo_c,
                v_c,
                TipoChave::CofreSync,
                nova_kc.as_bytes(),
                &identidade.r_pub,
                &sobreviventes,
                |r| r.papel == PapelDispositivo::Par,
            )?;

            if let Some(bc) = workspaces_cat.iter_mut().find(|b| b.workspace_id == *bid) {
                bc.chave_versao_vigente = v_b;
                bc.chave_versao_cofre = v_c;
                bc.atualizado_em = agora_iso.clone();
            }
        }

        // K_canal (CRÍTICO 6): enumera TODOS os canais (log assinado ∪ `catalogo_canais` ∪ anel),
        // rotaciona cada um para `v_atual + 1` (CSPRNG) e re-sela a nova versão E as históricas
        // para `R_pub` + `Par`es sobreviventes (o revogado não recebe a nova versão).
        let mut ids_canal: BTreeSet<String> = estado_antes
            .chave_versao_vigente
            .keys()
            .filter_map(|e| e.strip_prefix(PREFIXO_ESCOPO_CANAL))
            .map(ToString::to_string)
            .collect();
        ids_canal.extend(canais_cat.iter().map(|c| c.canal_uuid.clone()));
        ids_canal.extend(anel.k_canal.keys().cloned());
        for cid in &ids_canal {
            if validar_id_canal(cid).is_err() {
                continue;
            }
            let escopo_k = format!("{PREFIXO_ESCOPO_CANAL}{cid}");
            let v_k = prox_versao_escopo(&estado_antes, anel.k_canal.get(cid), &escopo_k)?;
            let nova_kk = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_canal
                .entry(cid.clone())
                .or_default()
                .insert(v_k, *nova_kk.as_bytes());
            novas_versoes.insert(escopo_k.clone(), v_k);
            if let Some(mapa_hist) = anel.k_canal.get(cid) {
                for (&v_hist, k_hist) in mapa_hist {
                    selar_para_destinatarios(
                        &mut novos_envelopes,
                        &escopo_k,
                        v_hist,
                        TipoChave::Canal,
                        k_hist,
                        &identidade.r_pub,
                        &sobreviventes,
                        |r| r.papel == PapelDispositivo::Par,
                    )?;
                }
            }
        }
        if alvo_reg.papel == PapelDispositivo::Par {
            validar_cobertura_rotacao_canais(&estado_antes, &novas_versoes)?;
        }

        let hashes_novos: Vec<[u8; 32]> = novos_envelopes.iter().map(|e| e.hash_blake3).collect();
        let payload_rev = PayloadRevogar {
            motivo,
            nova_chave_versao: novas_versoes.clone(),
            envelopes_hashes: hashes_novos,
            envelopes_removidos: Vec::new(),
            substituir_envelopes: true,
        };
        let evento_rev = EventoLogDispositivos::criar_revogar(
            seq_novo,
            hash_ant,
            alvo_reg.device_pub,
            &payload_rev,
            &agora_iso,
            &chave_admin,
        )?;

        // C2: Grava o anel rotacionado no CHAVEIRO (via spawn_blocking) ANTES de gravar no catálogo/log!
        self.chaveiro_guardar_anel_async(identidade.dono_id.clone(), anel)
            .await?;

        let agora_secs = agora_unix_secs();
        let res_cat = (|| -> ResRede<()> {
            let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let estado_rev = cat.anexar_evento_com_envelopes_e_workspaces(
                &evento_rev,
                &novos_envelopes,
                &workspaces_cat,
                agora_secs,
            )?;
            let _ = cat.sincronizar_canais_com_estado(&estado_rev, agora_secs);
            Ok(())
        })();
        if let Err(e) = res_cat {
            let _ = self
                .chaveiro_guardar_anel_async(identidade.dono_id.clone(), anel_anterior)
                .await;
            return Err(e);
        }
        self.invalidar_cache_seguranca_carga();

        // Derruba imediatamente conexões ativas do dispositivo revogado e de eventuais revogados em cascata.
        let mut pubs_derrubar = vec![alvo_reg.device_pub];
        pubs_derrubar.extend(revogados_em_cascata_pubs.iter().copied());
        self.derrubar_dispositivos_revogados(&pubs_derrubar);

        // Atualiza a identidade de transporte (nova K_rede + versões anteriores em carência!) nos listeners ativos.
        self.atualizar_identidade_runtime_e_descoberta(Some(nova_k_rede))
            .await;

        // Propaga imediatamente o catálogo rotacionado aos pares sobreviventes online usando
        // `K_catalogo` em carência (`v_cat - 1`), para que recebam o `Revogar` e abram os
        // envelopes da nova versão de chaves sem precisar derrubar e reconectar.
        let v_cat_carencia = v_cat.saturating_sub(1).max(1);
        for (par_pub, tx) in self.listar_canais_urgentes_normais() {
            let g_push = Arc::clone(self);
            if let Ok(Ok(Some(resp))) = tokio::task::spawn_blocking(move || {
                g_push.tratar_catalogo_sync_pedido_sync(par_pub, 0, None, v_cat_carencia)
            })
            .await
                && let Ok(bytes) = serde_json::to_vec(&resp)
            {
                let _ = tx.send(bytes).await;
            }
        }

        // Só lista segredos de cofre para troca se algum dispositivo afetado tinha papel `Par`
        // (Companion e Librarian NUNCA recebem K_cofre_sync!).
        let algum_par_revogado = alvo_reg.papel == PapelDispositivo::Par
            || revogados_em_cascata_pubs.iter().any(|pk| {
                estado_sim
                    .dispositivos
                    .get(pk)
                    .is_some_and(|r| r.papel == PapelDispositivo::Par)
            });

        let segredos_para_trocar = if algum_par_revogado {
            let workspaces_cfg = {
                let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
                cfg.workspaces.clone()
            };
            coletar_segredos_para_trocar(&workspaces_cfg)
        } else {
            Vec::new()
        };

        let revogados_cascata_ids: Vec<String> = revogados_em_cascata_pubs
            .iter()
            .filter_map(|pk| estado_sim.dispositivos.get(pk).map(|r| r.device_id.clone()))
            .collect();

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "dispositivo_revogado",
            "device_id": alvo_reg.device_id,
            "device_pub_hex": hex_minusculo(&alvo_reg.device_pub),
            "revogados_em_cascata": revogados_cascata_ids,
        }));

        Ok(ResultadoRevogacao {
            device_id: alvo_reg.device_id,
            device_pub_hex: hex_minusculo(&alvo_reg.device_pub),
            revogados_em_cascata: revogados_cascata_ids,
            novas_versoes,
            segredos_para_trocar,
        })
    }

    // ---------- A2 / A4 / A5 / A6: Log remoto, arbitragem, envelopes e renovação de vigência ----------

    /// Aplica envelopes recebidos de um par (ex.: após rotação de chaves durante carência A2),
    /// validando cada envelope contra `hashes_envelopes_vigentes` do log local, gravando primeiro
    /// no chaveiro e atualizando o catálogo e o runtime ativo.
    pub async fn aplicar_envelopes_recebidos(&self, envelopes: &[EnvelopeChave]) -> ResRede<usize> {
        let (identidade, estado) = {
            let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            let identidade = cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
            })?;
            let estado = cat.reconstruir_estado_atual()?;
            (identidade, estado)
        };
        let mut anel = self
            .chaveiro_carregar_anel_async(identidade.dono_id.clone())
            .await?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;

        let proprio_x25519 = anel.device_x25519_pub();
        let mut aplicados = 0usize;
        let mut abertos: Vec<&EnvelopeChave> = Vec::new();
        for env in envelopes {
            if env.destinatario_pub != proprio_x25519 {
                continue;
            }
            if !estado.hashes_envelopes_vigentes.contains(&env.hash_blake3) {
                return Err(ErroRede::AssinaturaInvalida(format!(
                    "envelope de '{}' v{} não consta nos hashes vigentes do log",
                    env.escopo_id, env.chave_versao
                )));
            }
            let chave = abrir_envelope_chave(&anel.device_x25519_priv, env)?;
            inserir_chave_no_anel(&mut anel, env, *chave.as_bytes())?;
            abertos.push(env);
            aplicados += 1;
        }

        if aplicados > 0 {
            let nova_k_rede = anel
                .k_rede_vigente()
                .map(|(_, k)| ChaveSimetrica::de_bytes(*k));
            self.chaveiro_guardar_anel_async(identidade.dono_id.clone(), anel)
                .await?;
            let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
            for env in abertos {
                cat.salvar_envelope(env)?;
            }
            drop(cat);
            self.atualizar_identidade_runtime_e_descoberta(nova_k_rede)
                .await;
        }

        Ok(aplicados)
    }

    /// Mescla um log remoto de dispositivos com o log local (`mesclar_cadeias`, A4 + A6):
    /// - Se convergir: valida vigência dos autores de novos `Delegar` não-raiz (A6) e persiste o avanço;
    /// - Se detectar fork/revogação mútua: persiste cada dispositivo suspenso em `suspensoes_dispositivos`,
    ///   derruba conexões ativas desses dispositivos e emite `sinal_atencao` para a tela!
    pub fn sincronizar_log_remoto(
        &self,
        eventos_remotos: Vec<EventoLogDispositivos>,
    ) -> ResRede<ResultadoMescla> {
        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        let eventos_locais = cat.listar_log_dispositivos()?;
        let agora_secs = agora_unix_secs();

        let resultado = mesclar_cadeias(&identidade.raiz_pub, &eventos_locais, &eventos_remotos)?;
        match &resultado {
            ResultadoMescla::Convergiu { eventos, .. } => {
                let prefixo_comum = eventos_locais
                    .iter()
                    .zip(eventos.iter())
                    .take_while(|(a, b)| a.seq == b.seq && a.hash == b.hash)
                    .count();
                if eventos.len() != eventos_locais.len() || prefixo_comum < eventos_locais.len() {
                    // B2: Rejeita qualquer evento subsequente assinado por autor suspenso no catálogo
                    // (exceto após/quando um ArbitrarRaiz assinado pela raiz resolve o conflito).
                    let mut suspensos_ativos: BTreeSet<[u8; 32]> = cat
                        .listar_suspensoes()?
                        .into_iter()
                        .map(|(pk, _, _)| pk)
                        .collect();
                    for ev in &eventos[prefixo_comum..] {
                        if ev.tipo == TipoEventoLog::ArbitrarRaiz
                            && ev.ator_pub == identidade.raiz_pub
                        {
                            suspensos_ativos.clear();
                        } else {
                            validar_autor_nao_suspenso(ev, &identidade.raiz_pub, &suspensos_ativos)?;
                        }
                    }

                    // A6: Valida vigência do autor de novos eventos `Delegar` emitidos por não-raiz
                    // quando o atestado do autor consta (ou deve constar) no catálogo.
                    let atestados_ativos = carregar_atestados_ativos(&cat)?;
                    if !atestados_ativos.is_empty() {
                        let mut estado_parcial =
                            reconstruir_estado(&identidade.raiz_pub, &eventos[..prefixo_comum])?;
                        for (i, ev) in eventos[prefixo_comum..].iter().enumerate() {
                            if ev.tipo == TipoEventoLog::Delegar
                                && ev.ator_pub != identidade.raiz_pub
                            {
                                validar_vigencia_autor_evento(
                                    ev,
                                    &estado_parcial,
                                    &atestados_ativos,
                                    agora_secs,
                                )?;
                            }
                            let fim = prefixo_comum + i + 1;
                            estado_parcial =
                                reconstruir_estado(&identidade.raiz_pub, &eventos[..fim])?;
                        }
                    }

                    cat.reaplicar_log(eventos, agora_secs)?;
                    self.invalidar_cache_seguranca_carga();
                    drop(cat);
                    // #150: revogação que chegou pelo log derruba a tela daquele dispositivo na hora
                    self.derrubar_telas_de_revogados();
                    self.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "log_sincronizado",
                        "seq": eventos.last().map(|e| e.seq).unwrap_or(0),
                    }));
                }
            }
            ResultadoMescla::RebaseDisjunto {
                cadeia_vencedora,
                eventos_reaplicar_locais,
            } => {
                if !eventos_reaplicar_locais.is_empty() {
                    cat.reaplicar_log(cadeia_vencedora, agora_secs)?;
                    self.invalidar_cache_seguranca_carga();
                    drop(cat);
                    self.derrubar_telas_de_revogados();
                    self.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "log_sincronizado",
                        "seq": cadeia_vencedora.last().map(|e| e.seq).unwrap_or(0),
                    }));
                }
            }
            ResultadoMescla::Conflito {
                ponto_divergencia_seq,
                dispositivos_suspensos,
                revogacao_mutua,
                motivo,
                ..
            } => {
                let mut pubs_derrubar = Vec::with_capacity(dispositivos_suspensos.len());
                for dev_pub in dispositivos_suspensos {
                    cat.registrar_suspensao(dev_pub, motivo, agora_secs)?;
                    pubs_derrubar.push(*dev_pub);
                }
                self.invalidar_cache_seguranca_carga();
                self.derrubar_dispositivos_revogados(&pubs_derrubar);

                let suspensos_hex: Vec<String> =
                    pubs_derrubar.iter().map(|p| hex_minusculo(p)).collect();
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "sinal_atencao",
                    "motivo": motivo,
                    "ponto_divergencia_seq": ponto_divergencia_seq,
                    "revogacao_mutua": revogacao_mutua,
                    "dispositivos_suspensos": suspensos_hex,
                }));
            }
        }

        Ok(resultado)
    }

    /// Arbitra um fork/suspensão no log usando a Chave de Recuperação offline em RAM (A4):
    /// deriva a raiz temporariamente, emite `ArbitrarRaiz`, anexa ao log, limpa
    /// `suspensoes_dispositivos` e zera a raiz imediatamente da RAM.
    pub async fn arbitrar_fork_com_semente(
        self: &Arc<Self>,
        codigo_semente: &str,
        dispositivo_revogado_pub: Option<[u8; 32]>,
        justificativa: &str,
    ) -> ResRede<()> {
        let semente = SementeOffline::de_codigo(codigo_semente)?;
        let raiz = semente.derivar_raiz();

        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        if raiz.dono_pub() != identidade.raiz_pub {
            return Err(ErroRede::SementeInvalida(
                "a chave de recuperação informada não corresponde a esta Rede Pessoal".into(),
            ));
        }

        let estado_atual = cat.reconstruir_estado_atual()?;
        let suspensos = cat.listar_suspensoes()?;

        let revogar_dispositivos: Vec<[u8; 32]> = dispositivo_revogado_pub.into_iter().collect();
        let liberar_dispositivos: Vec<[u8; 32]> = suspensos
            .into_iter()
            .map(|(pk, _, _)| pk)
            .filter(|pk| dispositivo_revogado_pub != Some(*pk))
            .collect();

        let agora_iso = crate::db::agora();
        let agora_secs = agora_unix_secs();

        let payload = PayloadArbitrarRaiz {
            motivo: justificativa.trim().to_string(),
            revogar_dispositivos: revogar_dispositivos.clone(),
            liberar_dispositivos,
            ramo_descartado_hash: None,
            nova_chave_versao: BTreeMap::new(),
            envelopes_hashes: Vec::new(),
            envelopes_removidos: Vec::new(),
            substituir_envelopes: false,
        };
        let payload_json = serde_json::to_string(&payload).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando ArbitrarRaiz: {e}"))
        })?;

        let mut evento = EventoLogDispositivos {
            seq: estado_atual.cabeca_log.seq + 1,
            hash_anterior: estado_atual.cabeca_log.hash,
            hash: [0u8; 32],
            tipo: TipoEventoLog::ArbitrarRaiz,
            ator_pub: raiz.dono_pub(),
            alvo_pub: None,
            payload_json,
            assinatura: Vec::new(),
            criado_em: agora_iso,
        };
        evento.hash = evento.calcular_hash();
        evento.assinatura = raiz.assinar_com_raiz(&evento.hash).to_vec();

        // Zera a semente e a raiz imediatamente após assinar.
        drop(raiz);
        drop(semente);

        cat.anexar_evento_log(&evento, agora_secs)?;
        cat.limpar_suspensoes_por_arbitragem()?;
        drop(cat);
        self.invalidar_cache_seguranca_carga();

        if !revogar_dispositivos.is_empty() {
            self.derrubar_dispositivos_revogados(&revogar_dispositivos);
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "fork_arbitrado",
            "seq": evento.seq,
            "justificativa": justificativa,
        }));

        Ok(())
    }

    /// Reautoriza o dispositivo local cujo atestado de vigência venceu (> 180d para `Par`/`Librarian`,
    /// > 90d para `Companion` — cenário "12 meses no Alasca") usando a Chave de Recuperação offline
    /// temporariamente em RAM (zerada automaticamente no `Drop`).
    pub async fn reautorizar_com_semente(
        &self,
        codigo_semente: &str,
    ) -> ResRede<AtestadoVigencia> {
        self.invalidar_cache_chaveiro_e_estado();
        let semente = SementeOffline::de_codigo(codigo_semente)?;
        let raiz = semente.derivar_raiz();

        let caminho_cat = self.caminho_catalogo();
        let identidade = {
            let cat = CatalogoDono::abrir(&caminho_cat)?;
            cat.obter_identidade()?.ok_or_else(|| {
                ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
            })?
        };

        if raiz.dono_id() != identidade.dono_id || raiz.dono_pub() != identidade.raiz_pub {
            return Err(ErroRede::SementeInvalida(
                "a chave de recuperação informada não corresponde a esta Rede Pessoal".into(),
            ));
        }

        let anel = self
            .chaveiro_carregar_anel_async(identidade.dono_id.clone())
            .await?
            .ok_or_else(|| {
                ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
            })?;

        let device_pub = anel.device_ed25519_pub();
        let agora_secs = agora_unix_secs();

        let atestado = {
            let mut cat = CatalogoDono::abrir(&caminho_cat)?;
            let estado = cat.reconstruir_estado_atual()?;

            if cat.esta_suspenso(&device_pub)? {
                return Err(ErroRede::ConflitoLog(
                    "dispositivo local está suspenso por conflito/fork no log; use a arbitragem de fork com Chave de Recuperação"
                        .into(),
                ));
            }
            if estado.revogados.contains(&device_pub) {
                return Err(ErroRede::DispositivoRevogado(
                    "dispositivo local foi revogado e não pode ser reautorizado".into(),
                ));
            }
            let reg = estado.dispositivos.get(&device_pub).ok_or_else(|| {
                ErroRede::NaoAutorizado("dispositivo local não consta no log assinado".into())
            })?;
            match reg.status {
                EstadoDispositivo::Ativo => {}
                EstadoDispositivo::Revogado => {
                    return Err(ErroRede::DispositivoRevogado(
                        "dispositivo local foi revogado e não pode ser reautorizado".into(),
                    ));
                }
                EstadoDispositivo::Suspenso => {
                    return Err(ErroRede::ConflitoLog(
                        "dispositivo local está suspenso por conflito/fork no log; use a arbitragem de fork com Chave de Recuperação"
                            .into(),
                    ));
                }
                EstadoDispositivo::Aposentado => {
                    return Err(ErroRede::NaoAutorizado(
                        "dispositivo local está aposentado e não pode ser reautorizado".into(),
                    ));
                }
            }

            let device_signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
            let raiz_signing = raiz.chave_assinatura_raiz();
            let novo = criar_atestado_inicial(
                &identidade.dono_id,
                reg.papel,
                reg.capacidades.clone(),
                estado.cabeca_log,
                agora_secs,
                &device_signing,
                &raiz_signing,
            )?;
            drop(raiz_signing);
            drop(device_signing);
            drop(raiz);
            drop(semente);

            verificar_atestado(
                &novo,
                &estado,
                &identidade.dono_id,
                &identidade.raiz_pub,
                agora_secs,
            )?;
            cat.salvar_atestado_verificado(&novo, agora_secs)?;
            novo
        };
        self.invalidar_cache_seguranca_carga();

        // Se a rede estiver ativa, recarrega a identidade de transporte em RAM sem reiniciar o app.
        if let Ok(nova_id) = self.identidade_transporte_async().await {
            let mut rt = self.runtime.lock().await;
            if let Some(ativo) = rt.as_mut() {
                *ativo
                    .identidade_ativa
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = nova_id;
            }
        }

        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "vigencia_renovada",
            "emitido_em": atestado.emitido_em,
            "expira_em": atestado.expira_em,
        }));

        Ok(atestado)
    }

    /// Verifica se o atestado local atingiu a janela de autorrenovação (`precisa_renovar`, >= 7d)
    /// e, em caso positivo, devolve um novo `AtestadoVigencia` assinado pelo próprio aparelho
    /// pronto para coassinatura por testemunha (A5).
    pub fn verificar_e_preparar_renovacao_local(
        &self,
        agora_unix: i64,
    ) -> ResRede<Option<AtestadoVigencia>> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        let estado = cat.reconstruir_estado_atual()?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;

        let device_pub = anel.device_ed25519_pub();
        let reg_at = cat.obter_atestado(&device_pub)?.ok_or_else(|| {
            ErroRede::VigenciaInvalida("atestado local ausente no catálogo".into())
        })?;
        if !precisa_renovar(&reg_at.atestado, agora_unix) {
            return Ok(None);
        }

        let reg = estado.dispositivos.get(&device_pub).ok_or_else(|| {
            ErroRede::NaoAutorizado("dispositivo local não consta no log assinado".into())
        })?;
        if reg.status != EstadoDispositivo::Ativo {
            return Err(ErroRede::NaoAutorizado(
                "dispositivo local não está ativo para renovar atestado".into(),
            ));
        }

        let signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let novo = criar_atestado_renovacao(
            &identidade.dono_id,
            reg.papel,
            reg.capacidades.clone(),
            estado.cabeca_log,
            agora_unix,
            &signing,
        )?;
        Ok(Some(novo))
    }

    /// Coassina um pedido de renovação de atestado de outro par (A5 + A6 + B1):
    /// - Exige que `atestado_parcial.device_pub == *par_pub_autenticado` (identidade autenticada no mTLS);
    /// - Exige que este aparelho seja testemunha elegível com atestado local vigente em `agora_unix` (A6);
    /// - Se a testemunha NÃO tiver atestado anterior válido daquele par no catálogo (ausente, anulado ou
    ///   expirado), **trata como vencido** e aplica a exceção estrita `pode_admin_renovar_vencido`
    ///   (permitido apenas de `admin` para `librarian`/`companion`, **nunca** para `par` vencido!).
    pub fn coassinar_renovacao_par(
        &self,
        mut atestado_parcial: AtestadoVigencia,
        par_pub_autenticado: &[u8; 32],
        agora_unix: i64,
    ) -> ResRede<AtestadoVigencia> {
        if atestado_parcial.device_pub != *par_pub_autenticado {
            return Err(ErroRede::NaoAutorizado(
                "device_pub do pedido de renovação diverge do par autenticado na conexão".into(),
            ));
        }

        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        let estado = cat.reconstruir_estado_atual()?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;

        let proprio_pub = anel.device_ed25519_pub();
        if atestado_parcial.dono_id != identidade.dono_id {
            return Err(ErroRede::VigenciaInvalida(
                "dono_id divergente no pedido de renovação".into(),
            ));
        }
        if atestado_parcial.device_pub == proprio_pub {
            return Err(ErroRede::NaoAutorizado(
                "um dispositivo não pode atuar como testemunha de si mesmo".into(),
            ));
        }
        if !estado.pode_ser_testemunha_para(&proprio_pub, atestado_parcial.papel) {
            return Err(ErroRede::NaoAutorizado(
                "este dispositivo não tem permissão para testemunhar a renovação deste papel".into(),
            ));
        }

        // A6: Confirma que a testemunha local possui atestado de vigência ativo e válido em `agora_unix`.
        let atestados_ativos = carregar_atestados_ativos(&cat)?;
        let at_proprio = atestados_ativos.get(&proprio_pub).ok_or_else(|| {
            ErroRede::VigenciaInvalida("testemunha local não possui atestado vigente".into())
        })?;
        verificar_atestado(
            at_proprio,
            &estado,
            &identidade.dono_id,
            &identidade.raiz_pub,
            agora_unix,
        )?;

        // A5 + B1: Se a testemunha NÃO possui atestado anterior válido deste par (ausente, anulado
        // ou expirado em `agora_unix`), TRATA COMO VENCIDO e exige a exceção estrita
        // `pode_admin_renovar_vencido` (admin -> companion/librarian; NUNCA par vencido!).
        let reg_ant = cat.obter_atestado(&atestado_parcial.device_pub)?;
        let atestado_anterior_valido = match &reg_ant {
            Some(r) if r.anulado_em.is_none() && r.atestado.expira_em > agora_unix => {
                verificar_atestado(
                    &r.atestado,
                    &estado,
                    &identidade.dono_id,
                    &identidade.raiz_pub,
                    agora_unix,
                )
                .is_ok()
            }
            _ => false,
        };
        if !atestado_anterior_valido {
            let ref_vencido = reg_ant
                .filter(|r| r.anulado_em.is_none())
                .map(|r| r.atestado)
                .unwrap_or_else(|| atestado_parcial.clone());
            if !pode_admin_renovar_vencido(&proprio_pub, &ref_vencido, &estado) {
                return Err(ErroRede::VigenciaInvalida(
                    "atestado anterior do par ausente ou expirado; apenas admin ativo pode renovar librarian ou companion vencido (par vencido exige reautorização)".into(),
                ));
            }
        }

        let signing = SigningKey::from_bytes(&anel.device_ed25519_priv);
        assinar_atestado(&mut atestado_parcial, &signing);

        verificar_atestado_com_testemunhas(
            &atestado_parcial,
            &estado,
            &atestados_ativos,
            agora_unix,
        )?;

        cat.salvar_atestado(&atestado_parcial)?;
        Ok(atestado_parcial)
    }

    /// Valida (via `verificar_atestado_com_testemunhas`, A5 + A6), persiste no catálogo e
    /// atualiza o estado em memória de um atestado renovado.
    pub async fn aplicar_atestado_renovado(
        &self,
        atestado: AtestadoVigencia,
        agora_unix: i64,
    ) -> ResRede<()> {
        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        if atestado.dono_id != identidade.dono_id {
            return Err(ErroRede::VigenciaInvalida(
                "dono_id divergente no atestado renovado".into(),
            ));
        }
        let estado = cat.reconstruir_estado_atual()?;
        let atestados_ativos = carregar_atestados_ativos(&cat)?;

        verificar_atestado_com_testemunhas(&atestado, &estado, &atestados_ativos, agora_unix)?;
        cat.salvar_atestado(&atestado)?;
        drop(cat);

        // Atualiza `identidade_ativa` em RAM se o runtime estiver ativo.
        if let Ok(nova_id) = self.identidade_transporte_async().await {
            let mut rt = self.runtime.lock().await;
            if let Some(ativo) = rt.as_mut() {
                *ativo
                    .identidade_ativa
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = nova_id;
            }
        }
        Ok(())
    }

    // ---------- Helpers internos de listeners, conexões e pareamento ----------

    async fn atualizar_identidade_runtime_e_descoberta(
        &self,
        nova_k_rede: Option<ChaveSimetrica>,
    ) {
        let _guard = self.ouvintes_lock.lock().await;
        let nova_identidade = self.identidade_transporte_async().await.ok();
        let mut rt = self.runtime.lock().await;
        if let Some(ativo) = rt.as_mut() {
            if let Some(id_t) = nova_identidade {
                *ativo
                    .identidade_ativa
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = id_t;
            }
            if let Some(k_rede) = nova_k_rede {
                if let Some(desc) = ativo.descoberta.take() {
                    desc.parar().await;
                }
                if let Some(h) = ativo.tarefa_descoberta.take() {
                    h.abort();
                }
                let descoberta_lan = self
                    .cfg
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .preferencias
                    .rede
                    .descoberta_lan;
                if descoberta_lan {
                    let (desc, h_desc) = iniciar_descoberta_se_elegivel(
                        k_rede,
                        &ativo.enderecos_ouvintes,
                        Arc::clone(&self.filtro_descoberta),
                        ativo.gerente_weak.clone(),
                        ativo.parar_ouvintes_tx.subscribe(),
                    );
                    ativo.descoberta = desc;
                    ativo.tarefa_descoberta = h_desc;
                }
            }
        }
    }

    pub(super) async fn iniciar_ouvintes_internos(self: &Arc<Self>) -> ResRede<()> {
        let _guard = self.ouvintes_lock.lock().await;
        self.parar_ouvintes_e_conexoes_sem_lock().await;

        let (porta, interfaces_cfg) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                cfg.preferencias.rede.porta,
                cfg.preferencias.rede.interfaces.clone(),
            )
        };

        let ips = self.resolver_e_validar_interfaces(&interfaces_cfg)?;
        let ouvintes =
            vincular_ouvintes_seletivos(&ips, porta, self.permitir_loopback_teste).await?;

        self.iniciar_ouvintes_com_listeners_sem_lock(ouvintes).await
    }

    async fn iniciar_ouvintes_com_listeners(
        self: &Arc<Self>,
        ouvintes: Vec<TcpListener>,
    ) -> ResRede<()> {
        let _guard = self.ouvintes_lock.lock().await;
        self.parar_ouvintes_e_conexoes_sem_lock().await;
        self.iniciar_ouvintes_com_listeners_sem_lock(ouvintes).await
    }

    async fn iniciar_ouvintes_com_listeners_sem_lock(
        self: &Arc<Self>,
        ouvintes: Vec<TcpListener>,
    ) -> ResRede<()> {
        let identidade = self.identidade_transporte_async().await?;
        let descoberta_lan = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.descoberta_lan
        };

        let cert = gerar_certificado_anonimo()?;
        let cfg_srv = ConfigServidorTransporte::novo(&cert)?;

        let enderecos_ouvintes: Vec<SocketAddr> = ouvintes
            .iter()
            .filter_map(|l| l.local_addr().ok())
            .collect();

        let (parar_tx, _) = watch::channel(false);
        let identidade_ativa = Arc::new(RwLock::new(identidade.clone()));
        let mut tarefas_ouvintes = Vec::with_capacity(ouvintes.len());

        for listener in ouvintes {
            let mut parar_rx = parar_tx.subscribe();
            let cfg_srv_c = cfg_srv.clone();
            let id_ativa_c = identidade_ativa.clone();
            let gerente_c = Arc::clone(self);

            let handle = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = parar_rx.changed() => {
                            if *parar_rx.borrow() {
                                break;
                            }
                        }
                        res = listener.accept() => {
                            let Ok((tcp, peer_addr)) = res else {
                                break;
                            };
                            let cfg_c = cfg_srv_c.clone();
                            let id_snap = id_ativa_c.read().unwrap_or_else(|e| e.into_inner()).clone();
                            let hs_id = gerente_c.prox_hs_id.fetch_add(1, Ordering::Relaxed);
                            let g = Arc::clone(&gerente_c);
                            let g_limpar = Arc::clone(&gerente_c);
                            let hs_handle = tokio::spawn(async move {
                                g.tratar_conexao_entrada(tcp, peer_addr, cfg_c, id_snap).await;
                                g_limpar
                                    .tarefas_handshake
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&hs_id);
                            });
                            gerente_c
                                .tarefas_handshake
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(hs_id, hs_handle.abort_handle());
                        }
                    }
                }
            });
            tarefas_ouvintes.push(handle);
        }

        // B1: Tarefa periódica de autorrenovação de vigência em segundo plano enquanto a rede estiver ativa.
        let mut parar_renov_rx = parar_tx.subscribe();
        let gerente_renov = Arc::clone(self);
        let intervalo_renov = self.intervalo_renovacao;
        let tarefa_renovacao = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(intervalo_renov);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await; // consome tick imediato
            loop {
                tokio::select! {
                    _ = parar_renov_rx.changed() => {
                        if *parar_renov_rx.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        gerente_renov.disparar_renovacao_em_pares_ativos().await;
                    }
                }
            }
        }));

        // Tarefa de push P1 ao vivo com debounce curto (~60 ms) e coalescência de rajadas.
        // Encerrada imediatamente em `parar_ouvintes_e_conexoes_sem_lock` (`pausar_rede`).
        let (sujas_tx, mut sujas_rx) = mpsc::unbounded_channel::<SinalSyncLocal>();
        *self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(sujas_tx);
        self.registrar_integracao_chat();
        let mut parar_push_rx = parar_tx.subscribe();
        let gerente_push = Arc::clone(self);
        let tarefa_sync_push = Some(tokio::spawn(async move {
            loop {
                let primeiro = tokio::select! {
                    _ = parar_push_rx.changed() => {
                        if *parar_push_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    sinal = sujas_rx.recv() => match sinal {
                        Some(s) => s,
                        None => break,
                    }
                };

                let mut catalogo_alvo: Option<(bool, Option<[u8; 32]>)> = None;
                let mut workspaces_alvo: BTreeMap<String, Option<[u8; 32]>> = BTreeMap::new();
                let mut watermarks_alvo: BTreeSet<String> = BTreeSet::new();
                let mut cofres_alvo: BTreeMap<String, Option<[u8; 32]>> = BTreeMap::new();
                let mut chats_alvo: BTreeMap<Option<String>, Option<[u8; 32]>> = BTreeMap::new();

                let acumular = |sinal: SinalSyncLocal,
                                catalogo: &mut Option<(bool, Option<[u8; 32]>)>,
                                workspaces: &mut BTreeMap<String, Option<[u8; 32]>>,
                                watermarks: &mut BTreeSet<String>,
                                cofres: &mut BTreeMap<String, Option<[u8; 32]>>,
                                chats: &mut BTreeMap<Option<String>, Option<[u8; 32]>>| {
                    match sinal {
                        SinalSyncLocal::Catalogo {
                            publicar_novas,
                            excluir_par,
                        } => {
                            *catalogo = Some(match *catalogo {
                                Some((prev_pub, prev_exc)) => (
                                    prev_pub || publicar_novas,
                                    if prev_exc == excluir_par {
                                        prev_exc
                                    } else {
                                        None
                                    },
                                ),
                                None => (publicar_novas, excluir_par),
                            });
                        }
                        SinalSyncLocal::WatermarksWorkspace(bid) => {
                            watermarks.insert(bid);
                        }
                        SinalSyncLocal::Workspace { alvo, excluir_par } => {
                            workspaces
                                .entry(alvo)
                                .and_modify(|prev| {
                                    // Se chegou mutação local (excluir_par = None) ou de outro par,
                                    // não exclui nenhum destinatário.
                                    if *prev != excluir_par {
                                        *prev = None;
                                    }
                                })
                                .or_insert(excluir_par);
                        }
                        SinalSyncLocal::Cofre { alvo, excluir_par } => {
                            cofres
                                .entry(alvo)
                                .and_modify(|prev| {
                                    if *prev != excluir_par {
                                        *prev = None;
                                    }
                                })
                                .or_insert(excluir_par);
                        }
                        SinalSyncLocal::Chat { canal_uuid, excluir_par } => {
                            chats
                                .entry(canal_uuid)
                                .and_modify(|prev| {
                                    if *prev != excluir_par {
                                        *prev = None;
                                    }
                                })
                                .or_insert(excluir_par);
                        }
                    }
                };
                acumular(
                    primeiro,
                    &mut catalogo_alvo,
                    &mut workspaces_alvo,
                    &mut watermarks_alvo,
                    &mut cofres_alvo,
                    &mut chats_alvo,
                );

                // Janela de debounce coalescendo rajadas de escrita
                let dormir = tokio::time::sleep(DEBOUNCE_SYNC_PUSH);
                tokio::pin!(dormir);
                loop {
                    tokio::select! {
                        _ = parar_push_rx.changed() => {
                            if *parar_push_rx.borrow() {
                                return;
                            }
                        }
                        _ = &mut dormir => break,
                        sinal = sujas_rx.recv() => match sinal {
                            Some(s) => acumular(
                                s,
                                &mut catalogo_alvo,
                                &mut workspaces_alvo,
                                &mut watermarks_alvo,
                                &mut cofres_alvo,
                                &mut chats_alvo,
                            ),
                            None => return,
                        }
                    }
                }

                if let Some((publicar_novas, excluir_par)) = catalogo_alvo {
                    gerente_push
                        .processar_push_catalogo(publicar_novas, excluir_par)
                        .await;
                }
                for bid in watermarks_alvo {
                    if !gerente_push.workspace_habilitado_localmente(&bid) {
                        continue;
                    }
                    let pares = gerente_push.listar_canais_urgentes_normais();
                    for (par_pub, tx) in pares {
                        gerente_push
                            .enviar_watermarks_para_par(par_pub, &tx, Some(bid.clone()))
                            .await;
                    }
                    let pares_cofre = gerente_push.listar_canais_urgentes_cofre_normais();
                    for (par_pub, tx) in pares_cofre {
                        gerente_push
                            .enviar_watermarks_cofre_para_par(par_pub, &tx, Some(bid.clone()))
                            .await;
                    }
                }
                for (alvo, excluir) in workspaces_alvo {
                    gerente_push
                        .processar_push_workspaces(Some(alvo.as_str()), excluir)
                        .await;
                }
                for (alvo, excluir) in cofres_alvo {
                    gerente_push
                        .processar_push_cofres(Some(alvo.as_str()), excluir)
                        .await;
                }
                for (canal, excluir) in chats_alvo {
                    gerente_push
                        .processar_push_chat(canal.as_deref(), excluir)
                        .await;
                }
            }
        }));

        // Tarefa de bombeamento da fila P0/P2 no `canal_carga` (acorda por Notify e expira em voo a cada 5s).
        // Encerrada imediatamente em `parar_ouvintes_e_conexoes_sem_lock` (`pausar_rede`).
        let mut parar_carga_rx = parar_tx.subscribe();
        let gerente_carga = Arc::clone(self);
        let acordar_carga = Arc::clone(&self.carga_acordar);
        let tarefa_carga_bombeamento = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(5));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Reconcilia arquivos P2 pendentes ao subir/retomar a rede.
            let g_init = Arc::clone(&gerente_carga);
            let _ = tokio::task::spawn_blocking(move || g_init.enfileirar_p2_pendentes_todos_workspaces()).await;
            gerente_carga.bombear_fila_carga().await;
            let mut ultima_faxina_uploads = std::time::Instant::now();

            loop {
                tokio::select! {
                    _ = parar_carga_rx.changed() => {
                        if *parar_carga_rx.borrow() {
                            break;
                        }
                    }
                    _ = acordar_carga.notified() => {
                        gerente_carga.bombear_fila_carga().await;
                    }
                    _ = ticker.tick() => {
                        let exp = gerente_carga
                            .fila_carga
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .expirar_chunks_em_voo(TIMEOUT_CHUNK_EM_VOO);
                        if exp > 0 || gerente_carga.fila_carga.lock().unwrap_or_else(|e| e.into_inner()).tem_pendentes() {
                            gerente_carga.bombear_fila_carga().await;
                        }
                        // faxina periódica dos envios de anexo do Companion (expirados e parciais órfãos)
                        if ultima_faxina_uploads.elapsed() >= INTERVALO_FAXINA_UPLOADS {
                            ultima_faxina_uploads = std::time::Instant::now();
                            let g_fax = Arc::clone(&gerente_carga);
                            let _ = tokio::task::spawn_blocking(move || g_fax.companion.faxinar_uploads()).await;
                            // sessão de ditado sem nenhum quadro há 10 min (celular sumiu sem a conexão cair)
                            gerente_carga.companion.ditado.faxinar();
                        }
                    }
                }
            }
        }));

        let (descoberta, tarefa_descoberta) = if descoberta_lan {
            if let Ok((_, k_rede)) = identidade.k_rede_atual() {
                iniciar_descoberta_se_elegivel(
                    k_rede.clone(),
                    &enderecos_ouvintes,
                    Arc::clone(&self.filtro_descoberta),
                    Arc::downgrade(self),
                    parar_tx.subscribe(),
                )
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        let watcher = if self.watcher_habilitado {
            let workspaces_w = self.listar_workspaces_para_watcher();
            let g_w = Arc::clone(self);
            match WatcherWorkspaces::iniciar(
                self.pasta_atelier.clone(),
                workspaces_w,
                Arc::clone(&self.supressao_eco),
                self.watcher_debounce,
                Arc::new(move |bid: &str| {
                    g_w.notificar_workspace_sujo(bid);
                }),
            ) {
                Ok(w) => {
                    *self
                        .watcher_controle
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(w.controle());
                    Some(w)
                }
                Err(e) => {
                    eprintln!("atelier: watcher de arquivos não iniciou: {e}");
                    None
                }
            }
        } else {
            None
        };

        *self.enderecos_cache.write().unwrap_or_else(|e| e.into_inner()) =
            enderecos_ouvintes.clone();
        *self
            .proprio_pub_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(identidade.device_pub());

        // Empurra `companion_estado_rede` aos celulares conectados quando bancadas, somente leitura,
        // computadores da rede ou tema mudam (acordada por `estado_rede_notify` + conferência do tema a cada 1 s).
        let mut parar_estado_rx = parar_tx.subscribe();
        let gerente_estado = Arc::clone(self);
        let tarefa_estado_rede = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(1));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = parar_estado_rx.changed() => {
                        if *parar_estado_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    _ = gerente_estado.estado_rede_notify.notified() => {
                        tokio::time::sleep(Duration::from_millis(60)).await;
                    }
                    _ = ticker.tick() => {
                        if !gerente_estado.tema_mudou_desde_ultimo_push() {
                            continue;
                        }
                    }
                }
                gerente_estado.empurrar_estado_rede_companions().await;
            }
        }));

        let tarefa_reconexao = if self.reconexao_automatica {
            Some(self.iniciar_tarefa_reconexao(parar_tx.subscribe()))
        } else {
            None
        };

        *self.runtime.lock().await = Some(RuntimeAtivo {
            gerente_weak: Arc::downgrade(self),
            cert,
            enderecos_ouvintes,
            identidade_ativa,
            parar_ouvintes_tx: parar_tx,
            tarefas_ouvintes,
            descoberta,
            tarefa_descoberta,
            tarefa_reconexao,
            tarefa_renovacao,
            tarefa_sync_push,
            tarefa_estado_rede,
            tarefa_carga_bombeamento,
            watcher,
            assinaturas_rpc: Arc::clone(&self.assinaturas_rpc),
        });
        self.runtime_ativo_flag.store(true, Ordering::SeqCst);
        self.definir_erro_inicializacao(None);

        Ok(())
    }

    async fn disparar_renovacao_em_pares_ativos(self: &Arc<Self>) {
        let g_prep = Arc::clone(self);
        let agora = agora_unix_secs();
        let Ok(Ok(Some(atestado_parcial))) = tokio::task::spawn_blocking(move || {
            g_prep.verificar_e_preparar_renovacao_local(agora)
        })
        .await
        else {
            return;
        };

        let Ok(bytes) = serde_json::to_vec(&MensagemControleRede::RenovarPedido {
            atestado: atestado_parcial,
        }) else {
            return;
        };

        let canais: Vec<mpsc::Sender<Vec<u8>>> = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.values()
                .flat_map(|lista| lista.iter())
                .filter(|c| c.canal == CanalTransporte::Urgente)
                .map(|c| c.tx_enviar.clone())
                .collect()
        };

        if canais.is_empty() && !self.listar_librarians_conhecidos().is_empty() {
            let _ = self.renovar_vigencia_via_librarian(Some(agora), false).await;
            return;
        }

        for tx in canais {
            let _ = tx.try_send(bytes.clone());
        }
    }

    async fn parar_ouvintes_e_conexoes(&self) {
        let _guard = self.ouvintes_lock.lock().await;
        self.parar_ouvintes_e_conexoes_sem_lock().await;
        self.definir_erro_inicializacao(None);
    }

    async fn parar_ouvintes_e_conexoes_sem_lock(&self) {
        // 1. Encerra listeners TCP e tarefas de fundo ANTES de drenar handshakes e conexões,
        // garantindo que nenhum novo `accept()` registre conexão após `conexoes.drain()`.
        self.parar_detector_nativo_tela();
        *self
            .watcher_controle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let rt_opt = self.runtime.lock().await.take();
        self.runtime_ativo_flag.store(false, Ordering::SeqCst);
        *self.enderecos_cache.write().unwrap_or_else(|e| e.into_inner()) = Vec::new();
        *self
            .proprio_pub_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;

        if let Some(mut rt) = rt_opt {
            let _ = rt.parar_ouvintes_tx.send(true);
            for h in rt.tarefas_ouvintes.drain(..) {
                let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
            }
            if let Some(w) = rt.watcher.take() {
                w.parar().await;
            }
            if let Some(desc) = rt.descoberta.take() {
                desc.parar().await;
            }
            if let Some(h_desc) = rt.tarefa_descoberta.take() {
                h_desc.abort();
                let _ = h_desc.await;
            }
            if let Some(h_reconn) = rt.tarefa_reconexao.take() {
                h_reconn.abort();
                let _ = h_reconn.await;
            }
            if let Some(h_renov) = rt.tarefa_renovacao.take() {
                h_renov.abort();
                let _ = h_renov.await;
            }
            if let Some(h_push) = rt.tarefa_sync_push.take() {
                h_push.abort();
                let _ = h_push.await;
            }
            if let Some(h_estado) = rt.tarefa_estado_rede.take() {
                h_estado.abort();
                let _ = h_estado.await;
            }
            if let Some(h_carga) = rt.tarefa_carga_bombeamento.take() {
                h_carga.abort();
                let _ = h_carga.await;
            }
        }

        // 2. Aborta imediatamente quaisquer handshakes em andamento no loop de accept (§2.3).
        {
            let mut hs = self
                .tarefas_handshake
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for (_, abort_h) in hs.drain() {
                abort_h.abort();
            }
        }

        // 3. Derruba todas as conexões ativas (o guard RAII em executar_loop_heartbeat aborta leitor/escritor).
        let handles_conns: Vec<JoinHandle<()>> = {
            let mut mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            let mut hs = Vec::new();
            for (_, lista) in mapa.drain() {
                for c in lista {
                    let _ = c.derrubar_tx.send(true);
                    hs.push(c.handle);
                }
            }
            hs
        };
        for h in handles_conns {
            h.abort();
            let _ = h.await;
        }

        // 4. Limpa assinaturas RPC, estados em voo, fronteira P1 e chunks em voo.
        self.cancelar_todas_assinaturas_rpc();
        self.companion.ditado.descartar_todas();
        self.limpar_todos_rpcs_pendentes();
        self.ultimo_contato_par
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.pares_offline_confirmados
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.pares_com_sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .limpar();
        self.ultimo_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.watermarks_pedidos_em_aberto
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.cofre_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.cofre_watermarks_pedidos_em_aberto
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .limpar_tudo();
        self.canais_carga_conectando
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        {
            let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
            let _ = fila.expirar_chunks_em_voo(Duration::ZERO);
        }
        self.hidratacao_notify.notify_waiters();
    }

    /// Revogação/suspensão: derruba as conexões **e** o Portal de Tela (sessões de hospedeiro e pontes de cliente)
    /// desses dispositivos na hora, sem esperar a revalidação periódica da sessão.
    fn derrubar_dispositivos_revogados(&self, pubs: &[[u8; 32]]) {
        for pk in pubs {
            self.portal_tela.desconectar_por_device(pk, "dispositivo_revogado");
            self.companion.descartar_uploads_se(pk, &|_: &str| true);
            self.companion.ditado.descartar_do_par(pk);
        }
        self.derrubar_conexoes_de(pubs);
    }

    /// Reconfere no log quem tem sessão de tela agora e derruba os que deixaram de valer (revogação aplicada por
    /// sincronização do log).
    fn derrubar_telas_de_revogados(&self) {
        for pk in self.portal_tela.dispositivos_envolvidos() {
            if self.carregar_contexto_par_rpc_sync(&pk).is_err() {
                self.portal_tela.desconectar_por_device(&pk, "dispositivo_revogado");
            }
        }
        self.descartar_uploads_de_revogados();
        self.descartar_ditado_de_revogado();
    }

    /// Reconfere no log o dono da sessão de ditado: revogado, suspenso ou fora do log perde a sessão.
    fn descartar_ditado_de_revogado(&self) {
        let Some(pk) = self.companion.ditado.dono_da_sessao() else { return };
        if matches!(
            self.carregar_contexto_par_rpc_sync(&pk),
            Err(ErroRede::DispositivoRevogado(_)) | Err(ErroRede::NaoAutorizado(_))
        ) {
            self.companion.ditado.descartar_do_par(&pk);
        }
    }

    /// Reconfere no log os dispositivos com envio de anexo pendente (conectados ou não): revogado/suspenso perde
    /// todos; quem perdeu um Workspace perde os daquele Workspace.
    fn descartar_uploads_de_revogados(&self) {
        for pk in self.companion.dispositivos_com_uploads() {
            match self.carregar_contexto_par_rpc_sync(&pk) {
                Err(ErroRede::DispositivoRevogado(_)) | Err(ErroRede::NaoAutorizado(_)) => {
                    self.companion.descartar_uploads_se(&pk, &|_: &str| true);
                }
                Err(_) => {}
                Ok((_, autorizados, _)) => {
                    let fora: Vec<String> = self
                        .companion
                        .workspaces_com_uploads(&pk)
                        .into_iter()
                        .filter(|w| !autorizados.contains(w))
                        .collect();
                    if !fora.is_empty() {
                        self.companion.descartar_uploads_se(&pk, &|w: &str| fora.iter().any(|f| f == w));
                    }
                }
            }
        }
    }

    fn derrubar_conexoes_de(&self, pubs: &[[u8; 32]]) {
        let mut mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        let mut fronteira = self.fronteira_p1.lock().unwrap_or_else(|e| e.into_inner());
        let mut em_voo = self.ultimo_seq_em_voo.lock().unwrap_or_else(|e| e.into_inner());
        let mut wm_abertos = self
            .watermarks_pedidos_em_aberto
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut cofre_em_voo = self
            .cofre_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut cofre_wm_abertos = self
            .cofre_watermarks_pedidos_em_aberto
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for pk in pubs {
            self.cancelar_assinaturas_rpc_do_par(pk);
            self.limpar_rpcs_pendentes_do_par(pk);
            self.ultimo_contato_par
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(pk);
            self.pares_offline_confirmados
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(*pk);
            self.pares_com_sync_chat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(pk);
            fronteira.remover_par(pk);
            em_voo.retain(|(p, _), _| p != pk);
            wm_abertos.retain(|(p, _)| p != pk);
            cofre_em_voo.retain(|(p, _), _| p != pk);
            cofre_wm_abertos.retain(|(p, _)| p != pk);
            self.sync_chat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .limpar_par(pk);
            self.enderecos_escuta_par
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(pk);
            self.canais_carga_conectando
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(pk);
            self.fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .liberar_em_voo_do_par(pk);
            if let Some(lista) = mapa.remove(pk) {
                for c in lista {
                    let _ = c.derrubar_tx.send(true);
                    c.handle.abort();
                }
            }
        }
        drop(mapa);
        self.reconciliar_detector_nativo_tela();
    }

    async fn tratar_conexao_entrada(
        self: Arc<Self>,
        tcp: TcpStream,
        peer_addr: SocketAddr,
        cfg_srv: ConfigServidorTransporte,
        identidade: IdentidadeTransporte,
    ) {
        let validador = self
            .validador_catalogo()
            .com_proprio_pub(identidade.device_pub());
        let pareamento_aberto = self.janela.esta_aberta();
        // O runtime só existe com a rede ativa: o ingresso direto (Nome/IP) está sempre anunciado;
        // admin/controle remoto/limite de taxa são decididos dentro do protocolo (recusa limpa).
        let entrada = match aceitar_conexao_entrada_com_ingresso(
            tcp,
            peer_addr,
            &cfg_srv,
            pareamento_aberto,
            true,
            &identidade,
            &validador,
            OpcoesTransporte::default(),
        )
        .await
        {
            Ok(e) => e,
            Err(_) => {
                // Anti-enumeração: encerramento silencioso sem log ruidoso nem resposta ao par.
                return;
            }
        };

        match entrada {
            // #150: o canal de tela nunca entra no despachante P1/RPC/carga; vai direto para o Portal de Tela.
            ConexaoEntrada::Rede(conn) if conn.canal == CanalTransporte::Tela => {
                self.servir_canal_tela(conn, &identidade).await;
            }
            ConexaoEntrada::Rede(conn) => {
                self.registrar_e_servir_conexao_stream(conn, peer_addr, false);
            }
            ConexaoEntrada::Pareamento {
                stream,
                tls_exporter,
                peer_addr: _,
            } => {
                if !self.janela.esta_aberta() {
                    drop(stream);
                    return;
                }
                // A7: Rastreia a tarefa de pareamento para abortar imediatamente em cancelar/pausar.
                let pair_id = self.prox_pair_id.fetch_add(1, Ordering::Relaxed);
                let gerente_c = Arc::clone(&self);
                let gerente_limpar = Arc::clone(&self);
                let handle = tokio::spawn(async move {
                    gerente_c
                        .atender_pareamento_entrada(pair_id, stream, tls_exporter)
                        .await;
                    gerente_limpar
                        .tarefas_pareamento
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&pair_id);
                });
                self.tarefas_pareamento
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(pair_id, handle.abort_handle());
            }
            ConexaoEntrada::IngressoDireto {
                stream,
                tls_exporter,
                peer_addr,
            } => {
                let pair_id = self.prox_pair_id.fetch_add(1, Ordering::Relaxed);
                let cert_fp = cfg_srv.cert_fp_sha256;
                let mut ingressos = self.cancelamentos_ingresso.lock().unwrap_or_else(|e| e.into_inner());
                let cancelado = Arc::new(AtomicBool::new(false));
                ingressos.insert(pair_id, Arc::clone(&cancelado));
                let guarda = CancelamentoIngresso {
                    gerente: Arc::clone(&self),
                    tarefa_id: pair_id,
                    cancelado: Arc::clone(&cancelado),
                };
                let gerente_c = Arc::clone(&self);
                let gerente_limpar = Arc::clone(&self);
                let mut tarefas = self.tarefas_pareamento.lock().unwrap_or_else(|e| e.into_inner());
                let handle = tokio::spawn(async move {
                    let _guarda = guarda;
                    gerente_c
                        .atender_ingresso_direto_entrada(
                            pair_id,
                            stream,
                            tls_exporter,
                            peer_addr,
                            cert_fp,
                            cancelado,
                        )
                        .await;
                    gerente_limpar
                        .tarefas_pareamento
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&pair_id);
                });
                tarefas.insert(pair_id, handle.abort_handle());
            }
        }
    }

    fn registrar_e_servir_conexao_stream<S>(
        self: Arc<Self>,
        conn: ConexaoAutenticada<S>,
        peer_addr: SocketAddr,
        eh_cliente: bool,
    ) where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let par_pub = conn.par_pub;
        let par_papel = conn.par_atestado.papel;
        let canal = conn.canal;
        let somente_renovacao = conn.somente_renovacao;
        let limite = if somente_renovacao {
            LIMITE_FRAME_CONTROLE
        } else if canal == CanalTransporte::Urgente {
            LIMITE_FRAME_PADRAO
        } else {
            conn.limite_frame
        };
        let rota = classificar_ip_privado(peer_addr.ip())
            .unwrap_or("lan")
            .to_string();

        // Atualiza contato/visto_em e persiste o atestado recém-validado do par no catálogo
        // (exceto no lado servidor de sessão restrita `somente_renovacao`, onde o atestado está vencido).
        // Só registra `peer_addr` em `dispositivos.enderecos` quando `eh_cliente == true` (endereço de
        // escuta real do par); no lado servidor `peer_addr` tem porta efêmera de origem do cliente.
        if (!somente_renovacao || eh_cliente)
            && let Ok(mut cat) = CatalogoDono::abrir(&self.caminho_catalogo())
        {
            let _ = cat.salvar_atestado(&conn.par_atestado);
            let mut ends = cat
                .obter_dispositivo(&par_pub)
                .ok()
                .flatten()
                .map(|r| r.enderecos)
                .unwrap_or_default();
            if eh_cliente {
                let s_addr = peer_addr.to_string();
                if !ends.contains(&s_addr) {
                    ends.insert(0, s_addr);
                    ends.truncate(LIMITE_ENDERECOS_POR_PAR);
                }
            }
            let _ = cat.atualizar_contato_dispositivo(&par_pub, &ends, &crate::db::agora());
        }

        let conn_id = self.prox_conn_id.fetch_add(1, Ordering::Relaxed);
        let (derrubar_tx, mut derrubar_rx) = watch::channel(false);
        let (tx_out, rx_out) = mpsc::channel::<Vec<u8>>(128);
        let (tx_in, mut rx_in) = mpsc::channel::<Vec<u8>>(128);
        // A7: Barreira `pronto_tx`/`pronto_rx` garante que o registro em `self.conexoes`
        // aconteça ANTES de o loop iniciar ou poder tentar remover `conn_id`!
        let (pronto_tx, pronto_rx) = oneshot::channel::<()>();

        let gerente_c = Arc::clone(&self);
        let gerente_cons = Arc::clone(&self);
        let tx_out_cons = tx_out.clone();
        let derrubar_tx_cons = derrubar_tx.clone();
        let rota_ev = rota.clone();
        let rota_log = rota.clone();
        let stream = conn.into_inner();

        let handle = tokio::spawn(async move {
            let _ = pronto_rx.await;

            // M8: Rastreia todas as tasks RPC despachadas nesta conexão para abortá-las
            // imediatamente na desconexão ou em `pausar_rede`.
            struct GuardTarefasRpc {
                tarefas: Arc<Mutex<(bool, HashMap<u64, AbortHandle>)>>,
            }
            impl Drop for GuardTarefasRpc {
                fn drop(&mut self) {
                    let mut st = self.tarefas.lock().unwrap_or_else(|e| e.into_inner());
                    st.0 = true;
                    for (_, h) in st.1.drain() {
                        h.abort();
                    }
                }
            }
            let tarefas_rpc: Arc<Mutex<(bool, HashMap<u64, AbortHandle>)>> =
                Arc::new(Mutex::new((false, HashMap::new())));
            let _guard_rpcs_conn = GuardTarefasRpc {
                tarefas: Arc::clone(&tarefas_rpc),
            };
            let tarefas_rpc_cons = Arc::clone(&tarefas_rpc);

            // B1 + B2 + P1 + RPC: Despachante real de quadros JSON no canal `Urgente`.
            let consumidor = tokio::spawn(async move {
                let _guard_rpcs_cons = GuardTarefasRpc {
                    tarefas: Arc::clone(&tarefas_rpc_cons),
                };
                let prox_rpc_id = AtomicU64::new(1);

                if canal != CanalTransporte::Urgente {
                    if somente_renovacao {
                        let _ = derrubar_tx_cons.send(true);
                        return;
                    }
                    // Ao conectar `canal_carga`, reconcilia P2 pendentes e dispara bombeamento.
                    let g_rec = Arc::clone(&gerente_cons);
                    let _ = tokio::task::spawn_blocking(move || {
                        g_rec.enfileirar_p2_pendentes_todos_workspaces()
                    })
                    .await;
                    gerente_cons.carga_acordar.notify_one();

                    while let Some(frame) = rx_in.recv().await {
                        gerente_cons
                            .ultimo_contato_par
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(par_pub, Instant::now());
                        let msg_carga: MensagemCarga = match serde_json::from_slice(&frame) {
                            Ok(m) => m,
                            Err(_) => continue,
                        };
                        match msg_carga {
                            MensagemCarga::ChunkPedido { .. } => {
                                let g_srv = Arc::clone(&gerente_cons);
                                match tokio::task::spawn_blocking(move || {
                                    g_srv.tratar_chunk_pedido_sync(par_pub, msg_carga)
                                })
                                .await
                                {
                                    Ok(Ok((resp, upload_info))) => {
                                        if let Some((bid, bnome, auuid, cam, bytes_c, tam_total)) =
                                            upload_info
                                        {
                                            gerente_cons
                                                .fila_carga
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .registrar_upload(
                                                    &bid, &bnome, &auuid, &cam, bytes_c, tam_total,
                                                );
                                            gerente_cons.emitir_progresso_arquivo_throttled(
                                                &bid,
                                                &auuid,
                                                &cam,
                                                bytes_c,
                                                tam_total,
                                                if tam_total == 0 {
                                                    100
                                                } else {
                                                    ((bytes_c.saturating_mul(100)) / tam_total)
                                                        .min(100)
                                                        as u8
                                                },
                                                "up",
                                            );
                                        }
                                        if let Ok(bytes) = serde_json::to_vec(&resp) {
                                            let _ = tx_out_cons.send(bytes).await;
                                        }
                                    }
                                    Ok(Err(
                                        ErroRede::DispositivoRevogado(_)
                                        | ErroRede::ConflitoLog(_),
                                    )) => {
                                        let _ = derrubar_tx_cons.send(true);
                                        break;
                                    }
                                    Ok(Err(_)) | Err(_) => {}
                                }
                            }
                            MensagemCarga::ChunkResposta { .. } => {
                                gerente_cons
                                    .tratar_chunk_resposta(par_pub, msg_carga)
                                    .await;
                                gerente_cons.carga_acordar.notify_one();
                            }
                        }
                    }
                    return;
                }

                // Ao estabelecer sessão `Urgente`, dispara automaticamente `RenovarPedido`
                // se o atestado local já atingiu a janela de renovação (>= 7d ou vencido no cliente)!
                let servidor_restrito = somente_renovacao && !eh_cliente;
                if !servidor_restrito {
                    let g_prep = Arc::clone(&gerente_cons);
                    let agora = agora_unix_secs();
                    if let Ok(Ok(Some(atestado_parcial))) = tokio::task::spawn_blocking(move || {
                        g_prep.verificar_e_preparar_renovacao_local(agora)
                    })
                    .await
                        && let Ok(bytes) = serde_json::to_vec(&MensagemControleRede::RenovarPedido {
                            atestado: atestado_parcial,
                        })
                    {
                        let _ = tx_out_cons.send(bytes).await;
                    }
                }

                // Sessão `Urgente` normal (`!somente_renovacao`): inicia sync P1 de catálogo e bancadas.
                if !somente_renovacao {
                    gerente_cons
                        .iniciar_sync_p1_em_conexao(par_pub, &tx_out_cons)
                        .await;
                }

                while let Some(frame) = rx_in.recv().await {
                    if !somente_renovacao {
                        gerente_cons
                            .ultimo_contato_par
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(par_pub, Instant::now());
                    }
                    let quadro: QuadroUrgente = match serde_json::from_slice(&frame) {
                        Ok(q) => q,
                        Err(e) => {
                            if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                                mensagem: format!("quadro de controle inválido: {e}"),
                            }) {
                                let _ = tx_out_cons.send(b).await;
                            }
                            if somente_renovacao {
                                let _ = derrubar_tx_cons.send(true);
                                break;
                            }
                            continue;
                        }
                    };

                    if servidor_restrito
                        && !matches!(
                            quadro,
                            QuadroUrgente::Controle(MensagemControleRede::RenovarPedido { .. })
                        )
                    {
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: "sessão restrita a renovação aceita apenas RenovarPedido"
                                .into(),
                        }) {
                            let _ = tx_out_cons.send(b).await;
                        }
                        let _ = derrubar_tx_cons.send(true);
                        break;
                    }

                    if somente_renovacao && matches!(quadro, QuadroUrgente::P1(_) | QuadroUrgente::Rpc(_)) {
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: "quadro P1/RPC proibido em sessão restrita a renovação".into(),
                        }) {
                            let _ = tx_out_cons.send(b).await;
                        }
                        let _ = derrubar_tx_cons.send(true);
                        break;
                    }

                    match quadro {
                        QuadroUrgente::Controle(msg) => match msg {
                            MensagemControleRede::RenovarPedido { atestado } => {
                                let g_co = Arc::clone(&gerente_cons);
                                let agora = agora_unix_secs();
                                let resposta = match tokio::task::spawn_blocking(move || {
                                    g_co.coassinar_renovacao_par(atestado, &par_pub, agora)
                                })
                                .await
                                {
                                    Ok(Ok(renovado)) => MensagemControleRede::RenovarResposta {
                                        atestado: renovado,
                                    },
                                    Ok(Err(e)) => MensagemControleRede::ErroControle {
                                        mensagem: e.to_string(),
                                    },
                                    Err(e) => MensagemControleRede::ErroControle {
                                        mensagem: format!("erro interno ao coassinar renovação: {e}"),
                                    },
                                };
                                if let Ok(bytes) = serde_json::to_vec(&resposta) {
                                    let _ = tx_out_cons.send(bytes).await;
                                }
                            }
                            MensagemControleRede::RenovarResposta { atestado } => {
                                let agora = agora_unix_secs();
                                if gerente_cons
                                    .aplicar_atestado_renovado(atestado, agora)
                                    .await
                                    .is_ok()
                                {
                                    gerente_cons.emitir_tela(json!({
                                        "acao": "rede",
                                        "evento": "atestado_renovado",
                                    }));
                                }
                            }
                            MensagemControleRede::SincronizarLog { eventos } => {
                                let g_log = Arc::clone(&gerente_cons);
                                let res = tokio::task::spawn_blocking(move || {
                                    g_log.sincronizar_log_remoto(eventos)
                                })
                                .await;
                                match res {
                                    Ok(Ok(_)) => {}
                                    Ok(Err(e)) => {
                                        if let Ok(b) =
                                            serde_json::to_vec(&MensagemControleRede::ErroControle {
                                                mensagem: e.to_string(),
                                            })
                                        {
                                            let _ = tx_out_cons.send(b).await;
                                        }
                                    }
                                    Err(e) => {
                                        if let Ok(b) =
                                            serde_json::to_vec(&MensagemControleRede::ErroControle {
                                                mensagem: format!("erro interno sincronizando log: {e}"),
                                            })
                                        {
                                            let _ = tx_out_cons.send(b).await;
                                        }
                                    }
                                }
                            }
                            MensagemControleRede::ErroControle { .. } => {
                                // Não reenvia erro em resposta a erro para evitar loop.
                                // M3: O par rejeitou um quadro e não enviará SyncAck; limpa estado
                                // em voo / pedidos em aberto desse par para permitir reenvio limpo.
                                gerente_cons
                                    .ultimo_seq_em_voo
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .retain(|(p, _), _| p != &par_pub);
                                gerente_cons
                                    .watermarks_pedidos_em_aberto
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .retain(|(p, _)| p != &par_pub);
                                gerente_cons
                                    .cofre_seq_em_voo
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .retain(|(p, _), _| p != &par_pub);
                                gerente_cons
                                    .cofre_watermarks_pedidos_em_aberto
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .retain(|(p, _)| p != &par_pub);
                                gerente_cons
                                    .sync_chat
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .limpar_par(&par_pub);
                            }
                        },
                        QuadroUrgente::P1(msg_p1) => {
                            let derrubar = gerente_cons
                                .tratar_mensagem_p1(par_pub, msg_p1, &tx_out_cons)
                                .await;
                            if derrubar {
                                let _ = derrubar_tx_cons.send(true);
                                break;
                            }
                        }
                        QuadroUrgente::Rpc(msg_rpc) => {
                            // Comandos PTY seguem a ordem em que chegaram no canal, inclusive escritas sucessivas.
                            if matches!(msg_rpc, MensagemRpc::CompanionTerminalAbrirReq { .. }
                                | MensagemRpc::CompanionTerminalAssinar { .. }
                                | MensagemRpc::CompanionTerminalDesassinar { .. }
                                | MensagemRpc::CompanionTerminalEscreverReq { .. }
                                | MensagemRpc::CompanionTerminalRedimensionar { .. }
                                | MensagemRpc::CompanionTerminalFecharReq { .. })
                            {
                                gerente_cons.tratar_mensagem_rpc(par_pub, msg_rpc, &tx_out_cons).await;
                                continue;
                            }
                            // M8: Despacha `tratar_mensagem_rpc` em task própria (rastreada e abortada
                            // na desconexão / `pausar_rede`) para nunca bloquear P1, SyncAck ou heartbeat!
                            let rpc_id = prox_rpc_id.fetch_add(1, Ordering::Relaxed);
                            let tarefas_ref = Arc::clone(&tarefas_rpc_cons);
                            let g_rpc = Arc::clone(&gerente_cons);
                            let tx_rpc = tx_out_cons.clone();
                            let concluida = Arc::new(AtomicBool::new(false));
                            let concluida_task = Arc::clone(&concluida);
                            let h = tokio::spawn(async move {
                                g_rpc.tratar_mensagem_rpc(par_pub, msg_rpc, &tx_rpc).await;
                                concluida_task.store(true, Ordering::Release);
                                let mut st = tarefas_ref.lock().unwrap_or_else(|e| e.into_inner());
                                st.1.remove(&rpc_id);
                            });
                            let mut st = tarefas_rpc_cons
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            if st.0 {
                                h.abort();
                            } else if !concluida.load(Ordering::Acquire) {
                                st.1.insert(rpc_id, h.abort_handle());
                            }
                        }
                    }
                }
            });

            struct AbortarAoLargar(AbortHandle);
            impl Drop for AbortarAoLargar {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }
            let _guard_cons = AbortarAoLargar(consumidor.abort_handle());

            let loop_hb = executar_loop_heartbeat(
                stream,
                limite,
                ConfigHeartbeat::default(),
                rx_out,
                tx_in,
            );
            let motivo_fim: Result<(), String> = tokio::select! {
                res = loop_hb => res.map_err(|e| e.to_string()),
                _ = derrubar_rx.changed() => Err("cancelamento local (derrubada pelo atelier)".to_string()),
            };
            if par_papel == PapelDispositivo::Companion {
                eprintln!(
                    "atelier: companion canal {:?} encerrado (par {} conexão {} rota {}): {}",
                    canal,
                    abreviar_par_log(&par_pub),
                    conn_id,
                    rota_log,
                    descrever_fim_canal(&motivo_fim),
                );
            }
            consumidor.abort();

            // Remove exclusivamente a entrada com o mesmo `conn_id` monotônico.
            // Se este `conn_id` já foi removido (ex.: substituído por reconexão mais nova,
            // `derrubar_conexoes_de` ou `parar_ouvintes_e_conexoes`), NÃO executa cleanup
            // de `par_pub` para jamais interferir na conexão substituta!
            let (removida, ficou_offline, perdeu_urgente, perdeu_carga) = {
                let mut mapa = gerente_c.conexoes.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(lista) = mapa.get_mut(&par_pub) {
                    let antes = lista.len();
                    lista.retain(|c| c.id != conn_id);
                    if lista.len() == antes {
                        (false, false, false, false)
                    } else {
                        let tem_urgente = lista
                            .iter()
                            .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao);
                        let tem_carga = lista
                            .iter()
                            .any(|c| c.canal == CanalTransporte::Carga && !c.somente_renovacao);
                        if lista.is_empty() {
                            mapa.remove(&par_pub);
                            (
                                true,
                                true,
                                canal == CanalTransporte::Urgente,
                                canal == CanalTransporte::Carga,
                            )
                        } else {
                            (
                                true,
                                false,
                                canal == CanalTransporte::Urgente && !tem_urgente,
                                canal == CanalTransporte::Carga && !tem_carga,
                            )
                        }
                    }
                } else {
                    (false, false, false, false)
                }
            };

            // Se desconectou o único canal `Carga` ativo do par, recoloca imediatamente na fila
            // os chunks em voo desse par.
            if removida && perdeu_carga && !somente_renovacao {
                let liberados = gerente_c
                    .fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_em_voo_do_par(&par_pub);
                if liberados > 0 {
                    gerente_c.carga_acordar.notify_one();
                }
            }

            if removida && (ficou_offline || perdeu_urgente) && !somente_renovacao {
                gerente_c.cancelar_assinaturas_rpc_do_par(&par_pub);
                // o ditado do celular não sobrevive à conexão: o motor do PC volta para quem precisar
                gerente_c.companion.ditado.descartar_do_par(&par_pub);
                gerente_c.limpar_rpcs_pendentes_do_par(&par_pub);
                gerente_c
                    .ultimo_contato_par
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&par_pub);
                gerente_c
                    .pares_offline_confirmados
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(par_pub);
                gerente_c
                    .pares_com_sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&par_pub);
                gerente_c
                    .fronteira_p1
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remover_par(&par_pub);
                gerente_c
                    .ultimo_seq_em_voo
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _), _| p != &par_pub);
                gerente_c
                    .watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _)| p != &par_pub);
                gerente_c
                    .cofre_seq_em_voo
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _), _| p != &par_pub);
                gerente_c
                    .cofre_watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _)| p != &par_pub);
                gerente_c
                    .sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .limpar_par(&par_pub);
                let device_id_par = gerente_c.device_id_do_par(&par_pub);
                gerente_c.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "par_offline",
                    "device_id": device_id_par,
                    "device_pub_hex": hex_minusculo(&par_pub),
                }));
                if ficou_offline {
                    gerente_c.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "par_desconectado",
                        "device_pub_hex": hex_minusculo(&par_pub),
                    }));
                }
                if par_papel == PapelDispositivo::Par {
                    gerente_c.reconciliar_detector_nativo_tela();
                }
            }
        });

        // Anti-ping-pong em conexões `Urgente` simultâneas (`A -> B` e `B -> A` ao mesmo tempo):
        // se já existe conexão `Urgente` saudável muito recente (< 5s) na direção oposta,
        // aplica desempate determinístico por chave pública (`proprio_pub < par_pub` mantém sua
        // saída e descarta entrante duplicada; `proprio_pub > par_pub` aceita entrante e encerra
        // saída duplicada). Conexões mais antigas ou falhando continuam sendo substituídas.
        let proprio_pub_opt = *self
            .proprio_pub_cache
            .read()
            .unwrap_or_else(|e| e.into_inner());

        // Substitui eventual conexão anterior do mesmo `(canal, somente_renovacao)` para `par_pub`:
        // retira a antiga do mapa antes de sinalizar `derrubar_tx`, garantindo que `find()` sempre
        // roteie para a conexão nova e que o encerramento da antiga seja no-op (`removida == false`).
        let (era_primeira_conn_par, substituiu_mesmo_canal, descartada_por_desempate) = {
            let mut mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            let entrada = mapa.entry(par_pub).or_default();
            if canal == CanalTransporte::Urgente
                && !somente_renovacao
                && let Some(proprio_pub) = proprio_pub_opt
                && proprio_pub != par_pub
                && entrada.iter().any(|c| {
                    c.canal == CanalTransporte::Urgente
                        && !c.somente_renovacao
                        && c.eh_cliente != eh_cliente
                        && c.conectado_em.elapsed() < JANELA_ANTI_PING_PONG
                        && !c.tx_enviar.is_closed()
                })
            {
                let preferir_saida = proprio_pub < par_pub;
                if eh_cliente != preferir_saida {
                    let _ = derrubar_tx.send(true);
                    handle.abort();
                    (false, false, true)
                } else {
                    let primeira = entrada.is_empty();
                    let mut antigas_derrubar = Vec::new();
                    let mut i = 0;
                    while i < entrada.len() {
                        if entrada[i].canal == canal
                            && entrada[i].somente_renovacao == somente_renovacao
                        {
                            antigas_derrubar.push(entrada.swap_remove(i));
                        } else {
                            i += 1;
                        }
                    }
                    let substituiu = !antigas_derrubar.is_empty();
                    entrada.push(ConexaoAtiva {
                        id: conn_id,
                        canal,
                        papel: par_papel,
                        rota: rota.clone(),
                        peer_addr,
                        eh_cliente,
                        conectado_em: Instant::now(),
                        somente_renovacao,
                        tx_enviar: tx_out,
                        derrubar_tx,
                        handle,
                    });
                    for antiga in antigas_derrubar {
                        let _ = antiga.derrubar_tx.send(true);
                    }
                    (primeira, substituiu, false)
                }
            } else {
                let primeira = entrada.is_empty();
                let mut antigas_derrubar = Vec::new();
                let mut i = 0;
                while i < entrada.len() {
                    if entrada[i].canal == canal
                        && entrada[i].somente_renovacao == somente_renovacao
                    {
                        antigas_derrubar.push(entrada.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
                let substituiu = !antigas_derrubar.is_empty();
                entrada.push(ConexaoAtiva {
                    id: conn_id,
                    canal,
                    papel: par_papel,
                    rota: rota.clone(),
                    peer_addr,
                    eh_cliente,
                    conectado_em: Instant::now(),
                    somente_renovacao,
                    tx_enviar: tx_out,
                    derrubar_tx,
                    handle,
                });
                for antiga in antigas_derrubar {
                    let _ = antiga.derrubar_tx.send(true);
                }
                (primeira, substituiu, false)
            }
        };
        if descartada_por_desempate {
            if eh_cliente && canal == CanalTransporte::Urgente && !somente_renovacao {
                self.enderecos_escuta_par
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(par_pub, peer_addr);
            }
            return;
        }
        if substituiu_mesmo_canal && !somente_renovacao {
            if canal == CanalTransporte::Urgente {
                self.cancelar_assinaturas_rpc_do_par(&par_pub);
                self.limpar_rpcs_pendentes_do_par(&par_pub);
                self.fronteira_p1
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remover_par(&par_pub);
                self.ultimo_seq_em_voo
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _), _| p != &par_pub);
                self.watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _)| p != &par_pub);
                self.cofre_seq_em_voo
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _), _| p != &par_pub);
                self.cofre_watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .retain(|(p, _)| p != &par_pub);
                self.pares_com_sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&par_pub);
                self.sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .limpar_par(&par_pub);
            } else if canal == CanalTransporte::Carga {
                let liberados = self
                    .fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .liberar_em_voo_do_par(&par_pub);
                if liberados > 0 {
                    self.carga_acordar.notify_one();
                }
            }
        }
        if canal == CanalTransporte::Urgente && !somente_renovacao {
            if eh_cliente {
                self.enderecos_escuta_par
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(par_pub, peer_addr);
                // Abre o canal `Carga` em background para habilitar transferência bidirecional de chunks.
                self.disparar_abertura_canal_carga_se_necessario(par_pub, peer_addr);
            }
            self.ultimo_contato_par
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(par_pub, Instant::now());
            self.pares_offline_confirmados
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&par_pub);
        }
        let _ = pronto_tx.send(());

        if !somente_renovacao && (canal == CanalTransporte::Urgente || era_primeira_conn_par) {
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "par_conectado",
                "device_pub_hex": hex_minusculo(&par_pub),
                "rota": rota_ev,
            }));
        }
        if !somente_renovacao
            && canal == CanalTransporte::Urgente
            && par_papel == PapelDispositivo::Par
        {
            self.reconciliar_detector_nativo_tela();
        }
    }

    async fn atender_pareamento_entrada(
        self: Arc<Self>,
        tarefa_id: u64,
        stream: tokio_rustls::server::TlsStream<TcpStream>,
        tls_exporter: [u8; 32],
    ) {
        let sessao_id = Uuid::new_v4().to_string();
        let (tx_pedido, rx_pedido) = oneshot::channel::<PedidoAprovacaoPareamento>();
        let (tx_conf, rx_conf) = oneshot::channel::<bool>();

        // C3: Tanto PAKE quanto QR enviam os metadados do candidato (nome, SO, papel e SAS se PAKE)
        // antes da aprovação humana na tela do dispositivo confiável.
        let gerente_aprov = Arc::clone(&self);
        let sessao_aprov = sessao_id.clone();
        let watcher_aprov = tokio::spawn(async move {
            if let Ok(pedido) = rx_pedido.await {
                let expira_em = agora_unix_secs() + PAREAMENTO_TTL_SEGS as i64;
                gerente_aprov
                    .sessoes_sas
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(
                        sessao_aprov.clone(),
                        SessaoAprovacaoPendente {
                            lado: "servidor",
                            metodo: pedido.metodo.clone(),
                            sas: pedido.sas.clone(),
                            candidato_nome: pedido.candidato_nome.clone(),
                            candidato_os: pedido.candidato_os.clone(),
                            papel: pedido.papel,
                            origem_ip: None,
                            tx_confirmacao: Some(tx_conf),
                            expira_em,
                        },
                    );
                gerente_aprov.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_sas",
                    "lado": "servidor",
                    "sessao_id": sessao_aprov,
                    "metodo": pedido.metodo,
                    "sas": pedido.sas,
                    "candidato_nome": pedido.candidato_nome,
                    "candidato_os": pedido.candidato_os,
                    "papel": pedido.papel,
                }));
            }
        });

        let workspaces_autorizados = self.janela.workspaces_autorizados();
        let pareamento_cancelado = self
            .pareamento_cancelado
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let gerente_emitir = Arc::clone(&self);
        let gerente_rollback = Arc::clone(&self);
        let res = atender_pareamento_servidor(
            stream,
            tls_exporter,
            &self.janela,
            AprovacaoServidor {
                tx_pedido,
                rx_aprovacao: rx_conf,
            },
            move |solicitacao| {
                let sol = solicitacao.clone();
                let bancs = workspaces_autorizados.clone();
                let g = Arc::clone(&gerente_emitir);
                let cancelado = Arc::clone(&pareamento_cancelado);
                async move {
                    tokio::task::spawn_blocking(move || {
                        g.emitir_delegacao_e_boas_vindas(tarefa_id, &sol, &bancs, &cancelado)
                    })
                    .await
                    .map_err(|e| {
                        ErroRede::Io(format!("falha na tarefa de emissão de delegação: {e}"))
                    })?
                }
            },
            move |delegada: DelegacaoEmitida| {
                let g_rev = Arc::clone(&gerente_rollback);
                async move {
                    // B3 + Borda #1: Remove do rastreador para evitar dupla revogação caso
                    // cancelar_pareamento/pausar_rede já tenha drenado e assumido a revogação.
                    let pendente = g_rev
                        .delegacoes_aguardando_ack
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&tarefa_id);
                    if pendente.is_some()
                        && let Err(err_rev) = g_rev
                            .revogar_dispositivo(
                                &delegada.device_pub_hex,
                                Some("pareamento interrompido sem confirmação (ACK) do novo dispositivo".into()),
                            )
                            .await
                    {
                        g_rev.emitir_tela(json!({
                            "acao": "rede",
                            "evento": "sinal_atencao",
                            "device_pub_hex": delegada.device_pub_hex,
                            "motivo": format!(
                                "pareamento sem ACK; falha ao revogar/rotacionar automaticamente: {err_rev}"
                            ),
                        }));
                    }
                }
            },
        )
        .await;

        watcher_aprov.abort();
        self.sessoes_sas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sessao_id);

        match res {
            Ok(ok) => {
                // ACK válido recebido: delegação concluída com segurança.
                self.delegacoes_aguardando_ack
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&tarefa_id);
                *self.info_janela.lock().unwrap_or_else(|e| e.into_inner()) = None;
                // Os outros computadores admin precisam enxergar já o novo dispositivo no log.
                self.agendar_catalogo_so_pares();
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_concluido",
                    "lado": "servidor",
                    "sessao_id": sessao_id,
                    "device_id": ok.solicitacao.device_id,
                    "nome": ok.solicitacao.nome,
                    "os": ok.solicitacao.os,
                    "papel": ok.solicitacao.papel,
                }));
            }
            Err(e) => {
                // Caso raro: erro após commit de Delegar mas antes de ao_falhar_ack rodar.
                let restante = self
                    .delegacoes_aguardando_ack
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&tarefa_id);
                if let Some(dev_id) = restante {
                    self.revogar_delegacoes_sem_ack(vec![dev_id]).await;
                }
                if !self.janela.esta_aberta() {
                    *self.info_janela.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_erro",
                    "lado": "servidor",
                    "sessao_id": sessao_id,
                    "tentativas_restantes": self.janela.tentativas_restantes(),
                    "erro": e.to_string(),
                }));
            }
        }
    }

    /// Ingresso direto por Nome/IP (`ALPN atelier-ingresso-direto/1`): o celular bate na porta, o PC mostra
    /// o pop-up Aceitar/Recusar com o SAS de 6 dígitos (evento `pareamento_sas` e `pareamento.pendente_aprovacao`
    /// de `estado_atual()`), e só depois da aprovação entrega `K_rede`, atestado, log e endereços dos pares.
    async fn atender_ingresso_direto_entrada(
        self: Arc<Self>,
        tarefa_id: u64,
        stream: tokio_rustls::server::TlsStream<TcpStream>,
        tls_exporter: [u8; 32],
        peer_addr: SocketAddr,
        cert_fp_sha256: [u8; 32],
        cancelado: Arc<AtomicBool>,
    ) {
        let sessao_id = Uuid::new_v4().to_string();
        let origem_ip = peer_addr.ip().to_string();
        let (tx_pedido, rx_pedido) = oneshot::channel::<PedidoAprovacaoPareamento>();
        let (tx_conf, rx_conf) = oneshot::channel::<bool>();

        let gerente_aprov = Arc::clone(&self);
        let sessao_aprov = sessao_id.clone();
        let ip_aprov = origem_ip.clone();
        let cancelado_aprov = Arc::clone(&cancelado);
        let watcher_aprov = tokio::spawn(async move {
            if let Ok(pedido) = rx_pedido.await {
                let expira_em =
                    agora_unix_secs() + crate::rede::ingresso_direto::TTL_PEDIDO_PENDENTE.as_secs() as i64;
                let mut sessoes = gerente_aprov.sessoes_sas.lock().unwrap_or_else(|e| e.into_inner());
                if cancelado_aprov.load(Ordering::SeqCst) {
                    return;
                }
                sessoes.insert(
                    sessao_aprov.clone(),
                    SessaoAprovacaoPendente {
                        lado: "servidor",
                        metodo: pedido.metodo.clone(),
                        sas: pedido.sas.clone(),
                        candidato_nome: pedido.candidato_nome.clone(),
                        candidato_os: pedido.candidato_os.clone(),
                        papel: pedido.papel,
                        origem_ip: Some(ip_aprov.clone()),
                        tx_confirmacao: Some(tx_conf),
                        expira_em,
                    },
                );
                gerente_aprov.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_sas",
                    "lado": "servidor",
                    "sessao_id": sessao_aprov,
                    "metodo": pedido.metodo,
                    "sas": pedido.sas,
                    "candidato_nome": pedido.candidato_nome,
                    "candidato_os": pedido.candidato_os,
                    "origem_ip": ip_aprov,
                    "papel": pedido.papel,
                }));
            }
        });

        let dev = match DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier) {
            Ok(d) => d,
            Err(_) => {
                watcher_aprov.abort();
                return;
            }
        };
        let servidor = IdentidadeServidorIngresso {
            nome: dev.nome.clone(),
            device_id: dev.device_id.clone(),
            cert_fp_sha256,
        };
        let caminho_catalogo = self.caminho_catalogo();
        let chaveiro = Arc::clone(&self.chaveiro);
        let gerente_elegivel = Arc::clone(&self);
        let gerente_emitir = Arc::clone(&self);
        let gerente_rollback = Arc::clone(&self);
        let res = atender_ingresso_direto_servidor(
            stream,
            tls_exporter,
            peer_addr.ip(),
            sessao_id.clone(),
            &self.ingresso_direto,
            &servidor,
            move || {
                let (ativa, bloqueado) = {
                    let cfg = gerente_elegivel.cfg.read().unwrap_or_else(|e| e.into_inner());
                    (
                        cfg.preferencias.rede.estado == "ativa",
                        cfg.preferencias.rede.controle_remoto_bloqueado,
                    )
                };
                if !ativa {
                    return Err(MotivoRecusaIngresso::RedeInativa);
                }
                if bloqueado {
                    return Err(MotivoRecusaIngresso::ControleRemotoBloqueado);
                }
                exigir_admin_no_catalogo(&caminho_catalogo, chaveiro.as_ref())
                    .map_err(|_| MotivoRecusaIngresso::NaoAdmin)
            },
            AprovacaoServidor {
                tx_pedido,
                rx_aprovacao: rx_conf,
            },
            move |solicitacao| {
                let sol = solicitacao.clone();
                let g = Arc::clone(&gerente_emitir);
                let cancelado = Arc::clone(&cancelado);
                async move {
                    tokio::task::spawn_blocking(move || {
                        // Ingresso direto não leva bancadas: o admin as libera depois, em
                        // `atualizar_workspaces_companion`, e o celular recebe o push na hora.
                        g.emitir_delegacao_e_boas_vindas(tarefa_id, &sol, &[], &cancelado)
                    })
                    .await
                    .map_err(|e| {
                        ErroRede::Io(format!("falha na tarefa de emissão de delegação: {e}"))
                    })?
                }
            },
            move |delegada: DelegacaoEmitida| {
                let g_rev = Arc::clone(&gerente_rollback);
                async move {
                    let pendente = g_rev
                        .delegacoes_aguardando_ack
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&tarefa_id);
                    if pendente.is_some()
                        && let Err(err_rev) = g_rev
                            .revogar_dispositivo(
                                &delegada.device_pub_hex,
                                Some("ingresso direto interrompido sem confirmação (ACK) do celular".into()),
                            )
                            .await
                    {
                        g_rev.emitir_tela(json!({
                            "acao": "rede",
                            "evento": "sinal_atencao",
                            "device_pub_hex": delegada.device_pub_hex,
                            "motivo": format!(
                                "ingresso direto sem ACK; falha ao revogar/rotacionar automaticamente: {err_rev}"
                            ),
                        }));
                    }
                }
            },
        )
        .await;

        watcher_aprov.abort();
        let tinha_pedido = self
            .sessoes_sas
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&sessao_id)
            .is_some();

        match res {
            Ok(ok) => {
                self.delegacoes_aguardando_ack
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&tarefa_id);
                self.agendar_catalogo_so_pares();
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "pareamento_concluido",
                    "lado": "servidor",
                    "sessao_id": sessao_id,
                    "metodo": "ingresso_direto",
                    "device_id": ok.solicitacao.device_id,
                    "nome": ok.solicitacao.nome,
                    "os": ok.solicitacao.os,
                    "papel": ok.solicitacao.papel,
                }));
            }
            Err(e) => {
                let restante = self
                    .delegacoes_aguardando_ack
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&tarefa_id);
                if let Some(dev_id) = restante {
                    self.revogar_delegacoes_sem_ack(vec![dev_id]).await;
                }
                // Só avisa a tela quando havia pop-up aberto (recusas por limite/inelegível ficam quietas).
                if tinha_pedido {
                    self.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "pareamento_erro",
                        "lado": "servidor",
                        "metodo": "ingresso_direto",
                        "sessao_id": sessao_id,
                        "origem_ip": origem_ip,
                        "tentativas_restantes": self.janela.tentativas_restantes(),
                        "erro": e.to_string(),
                    }));
                }
            }
        }
    }

    // ---------- estado de rede empurrado ao Companion (Multi-PC) ----------

    /// Visão da conectividade dos pares para o Companion: `(online, endereço de escuta, bancadas por par)`.
    pub(super) fn snapshot_conectividade_pares(
        &self,
    ) -> (
        HashSet<[u8; 32]>,
        HashMap<[u8; 32], SocketAddr>,
        HashMap<[u8; 32], Vec<String>>,
    ) {
        let offline = self
            .pares_offline_confirmados
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let online: HashSet<[u8; 32]> = self
            .conexoes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(pk, lista)| {
                !offline.contains(*pk)
                    && lista
                        .iter()
                        .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
            })
            .map(|(pk, _)| *pk)
            .collect();
        let escuta = self
            .enderecos_escuta_par
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let ws = self
            .workspaces_por_par
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        (online, escuta, ws)
    }

    fn tema_mudou_desde_ultimo_push(&self) -> bool {
        let atual = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .preferencias
            .tema
            .trim()
            .to_owned();
        let mut ultimo = self
            .ultimo_tema_empurrado
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match ultimo.as_deref() {
            None => {
                *ultimo = Some(atual);
                false
            }
            Some(antigo) if antigo == atual => false,
            Some(_) => {
                *ultimo = Some(atual);
                true
            }
        }
    }

    fn conexoes_urgentes_companions(&self) -> Vec<([u8; 32], mpsc::Sender<Vec<u8>>)> {
        self
            .conexoes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|(pk, lista)| {
                lista
                    .iter()
                    .find(|c| {
                        c.canal == CanalTransporte::Urgente
                            && c.papel == PapelDispositivo::Companion
                            && !c.somente_renovacao
                    })
                    .map(|c| (*pk, c.tx_enviar.clone()))
            })
            .collect()
    }

    /// Atualiza os celulares conectados e encerra os recursos de Workspaces que saíram da lista.
    pub(super) async fn empurrar_estado_rede_companions(self: &Arc<Self>) {
        for (pk, tx) in self.conexoes_urgentes_companions() {
            let g = Arc::clone(self);
            let Ok(Ok(msg)) = tokio::task::spawn_blocking(move || {
                let geracao_antes = g.geracao_estado_companion();
                let (msg, autorizadas_catalogo, teve_erro_transitorio) =
                    g.montar_estado_rede_companion_detalhado_sync(pk)?;
                if g.geracao_estado_companion() != geracao_antes {
                    g.estado_rede_notify.notify_one();
                    return Ok(None);
                }
                if teve_erro_transitorio {
                    // Erro transitório de SQLite ao ler algum workspace: só cancela recursos de
                    // workspaces confirmadamente revogados ou desabilitados localmente, sem abortar
                    // assinaturas ativas nem empurrar snapshot incompleto ao Companion.
                    if !g.cancelar_recursos_companion_se_geracao_igual(&pk, geracao_antes, |wid| {
                        !autorizadas_catalogo.iter().any(|id| id == wid)
                            || !g.workspace_habilitado_localmente(wid)
                    }) {
                        g.estado_rede_notify.notify_one();
                    }
                    return Ok(None);
                }
                if let MensagemRpc::CompanionEstadoRede { workspaces_autorizados, .. } = &msg
                    && !g.cancelar_recursos_companion_se_geracao_igual(&pk, geracao_antes, |wid| {
                        !workspaces_autorizados.iter().any(|id| id == wid)
                    })
                {
                    g.estado_rede_notify.notify_one();
                    return Ok(None);
                }
                Ok::<_, companion_rpc::ErroCompanion>(Some((msg, geracao_antes)))
            })
            .await
            else {
                continue;
            };
            let Some((msg, geracao_antes)) = msg else {
                continue;
            };
            let Ok(bytes) = serde_json::to_vec(&msg) else {
                continue;
            };
            if self.geracao_estado_companion() != geracao_antes {
                self.estado_rede_notify.notify_one();
                continue;
            }
            if !self.companion.registrar_estado_rede_enviado(pk, &bytes) {
                continue;
            }
            if tokio::time::timeout(Duration::from_secs(2), tx.send(bytes))
                .await
                .is_err_and(|_| true)
            {
                self.companion.esquecer_estado_rede_enviado(&pk);
            }
        }
    }

    /// B3 + M5: Persiste `Delegar` + envelopes no catálogo/log **ANTES** de montar e devolver
    /// `PacoteBoasVindas`, garantindo que nenhuma chave do cofre ou da rede circule sem rastro
    /// e verificando `pareamento_cancelado` sob a barreira de emissão antes de comitar!
    fn emitir_delegacao_e_boas_vindas(
        &self,
        tarefa_id: u64,
        solicitacao: &SolicitacaoDelegacao,
        workspaces_autorizados: &[String],
        pareamento_cancelado: &AtomicBool,
    ) -> ResRede<(PacoteBoasVindas, DelegacaoEmitida)> {
        if pareamento_cancelado.load(Ordering::SeqCst) {
            return Err(ErroRede::Invalido(
                "pareamento cancelado antes de emitir delegação".into(),
            ));
        }
        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade de rede ausente no catálogo local".into())
        })?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;

        let proprio_pub = anel.device_ed25519_pub();
        let estado_atual = cat.reconstruir_estado_atual()?;
        if !estado_atual.eh_admin_ativo(&proprio_pub) {
            return Err(ErroRede::NaoAutorizado(
                "dispositivo local não tem permissão admin ativa para delegar".into(),
            ));
        }

        let capacidades = match solicitacao.papel {
            PapelDispositivo::Par => vec!["admin".into()],
            PapelDispositivo::Librarian => vec!["sync".into()],
            PapelDispositivo::Companion => {
                vec!["assinar".into(), "responder".into(), "parar".into()]
            }
        };

        // Monta envelopes X25519 das chaves vigentes respeitando estritamente o papel.
        let mut envelopes_novos: Vec<EnvelopeChave> = Vec::new();
        let mut chaves_versao: BTreeMap<String, u32> = BTreeMap::new();

        let (v_rede, k_rede) = anel
            .k_rede_vigente()
            .ok_or_else(|| ErroRede::Cripto("K_rede ausente no anel".into()))?;
        envelopes_novos.push(criar_envelope_chave(
            "rede",
            v_rede,
            TipoChave::Rede,
            &solicitacao.x25519_pub,
            k_rede,
        )?);
        chaves_versao.insert("rede".into(), v_rede);

        if matches!(
            solicitacao.papel,
            PapelDispositivo::Par | PapelDispositivo::Companion
        ) && let Some((v_cat, k_cat)) = anel.k_catalogo_vigente()
        {
            envelopes_novos.push(criar_envelope_chave(
                "catalogo_dono",
                v_cat,
                TipoChave::Catalogo,
                &solicitacao.x25519_pub,
                k_cat,
            )?);
            chaves_versao.insert("catalogo_dono".into(), v_cat);
        }

        match solicitacao.papel {
            PapelDispositivo::Par => {
                for (bid, mapa_v) in &anel.k_workspace {
                    let escopo = crate::contratos_v1::escopo_workspace(&bid);
                    if let Some((&v_max, _)) = mapa_v.iter().next_back() {
                        chaves_versao.insert(escopo.clone(), v_max);
                        for (&v, k) in mapa_v {
                            envelopes_novos.push(criar_envelope_chave(
                                &escopo,
                                v,
                                TipoChave::Workspace,
                                &solicitacao.x25519_pub,
                                k,
                            )?);
                        }
                    }
                }
            }
            PapelDispositivo::Companion => {
                // A4: Companion recebe APENAS as bancadas explicitamente autorizadas pelo admin
                // (incluindo TODAS as versões históricas de `K_bancada` no anel para abrir ops
                // históricas de autores revogados/aposentados), e NUNCA K_cofre_sync!
                let mut vistas: BTreeSet<&str> = BTreeSet::new();
                for bid_raw in workspaces_autorizados {
                    let bid = bid_raw.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE).unwrap_or(bid_raw);
                    if !vistas.insert(bid) {
                        continue;
                    }
                    if let Some(mapa_v) = anel.k_workspace.get(bid)
                        && let Some((&v_max, _)) = mapa_v.iter().next_back()
                    {
                        let escopo = crate::contratos_v1::escopo_workspace(&bid);
                        chaves_versao.insert(escopo.clone(), v_max);
                        for (&v, k) in mapa_v {
                            envelopes_novos.push(criar_envelope_chave(
                                &escopo,
                                v,
                                TipoChave::Workspace,
                                &solicitacao.x25519_pub,
                                k,
                            )?);
                        }
                    }
                }
            }
            PapelDispositivo::Librarian => {
                // Librarian é zero-knowledge: recebe apenas K_rede.
            }
        }

        // `K_canal` (chat) vai APENAS para `par`: todas as versões vigentes e históricas de cada
        // canal autorizado pelo log, com `chaves_versao` igual à vigente do log (um `Delegar` de
        // não-gênese nunca pode avançar versão).
        if solicitacao.papel == PapelDispositivo::Par {
            for (cid, mapa_v) in &anel.k_canal {
                let escopo = format!("{PREFIXO_ESCOPO_CANAL}{cid}");
                let Some(&v_vigente) = estado_atual.chave_versao_vigente.get(&escopo) else {
                    continue;
                };
                let mut selou = false;
                for (&v, k) in mapa_v.range(..=v_vigente) {
                    envelopes_novos.push(criar_envelope_chave(
                        &escopo,
                        v,
                        TipoChave::Canal,
                        &solicitacao.x25519_pub,
                        k,
                    )?);
                    selou = true;
                }
                if selou {
                    chaves_versao.insert(escopo, v_vigente);
                }
            }
        }

        // REGRA DURA (§3.1): `K_cofre_sync` vai APENAS para `par` — NUNCA para `companion` nem `librarian`!
        if solicitacao.papel == PapelDispositivo::Par {
            for (bid, mapa_v) in &anel.k_cofre_sync {
                let escopo = crate::contratos_v1::escopo_cofre(&bid);
                if let Some((&v_max, _)) = mapa_v.iter().next_back() {
                    chaves_versao.insert(escopo.clone(), v_max);
                }
                for (&v, k) in mapa_v {
                    envelopes_novos.push(criar_envelope_chave(
                        &escopo,
                        v,
                        TipoChave::CofreSync,
                        &solicitacao.x25519_pub,
                        k,
                    )?);
                }
            }
        }

        let envelopes_hashes: Vec<[u8; 32]> =
            envelopes_novos.iter().map(|e| e.hash_blake3).collect();

        let payload_del = PayloadDelegar {
            device_id: solicitacao.device_id.clone(),
            x25519_pub: solicitacao.x25519_pub,
            nome: solicitacao.nome.clone(),
            papel: solicitacao.papel,
            capacidades: capacidades.clone(),
            os: solicitacao.os.clone(),
            agentes_disponiveis: solicitacao.agentes_disponiveis.clone(),
            aceita_worker: false,
            max_slots: 0,
            estado_worker: EstadoWorker::Desligado,
            envelopes_hashes,
            chaves_versao,
        };

        let chave_admin = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let agora_iso = crate::db::agora();
        let agora_secs = agora_unix_secs();

        let evento = EventoLogDispositivos::criar_delegar(
            estado_atual.cabeca_log.seq + 1,
            estado_atual.cabeca_log.hash,
            solicitacao.device_pub,
            &payload_del,
            agora_iso,
            &chave_admin,
        )?;

        // A6: Valida que o autor local de `Delegar` (não-raiz) possui atestado vigente válido!
        let atestados_ativos = carregar_atestados_ativos(&cat)?;
        validar_vigencia_autor_evento(&evento, &estado_atual, &atestados_ativos, agora_secs)?;

        // B3 + M5: Sob a barreira de emissão, confere `pareamento_cancelado` antes de gravar o
        // `Delegar` e registra em `delegacoes_aguardando_ack` antes de soltar a barreira!
        let novo_estado = {
            let _barreira = self
                .barreira_emissao_delegacao
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if pareamento_cancelado.load(Ordering::SeqCst) {
                return Err(ErroRede::Invalido(
                    "pareamento cancelado antes de gravar delegação no catálogo".into(),
                ));
            }
            let st = cat.anexar_evento_com_envelopes_e_workspaces(
                &evento,
                &envelopes_novos,
                &[],
                agora_secs,
            )?;
            self.invalidar_cache_seguranca_carga();
            self.delegacoes_aguardando_ack
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(tarefa_id, solicitacao.device_id.clone());
            st
        };
        let log_eventos = cat.listar_log_dispositivos()?;

        // Pré-assina o atestado inicial com a testemunha `admin` local; o novo dispositivo
        // adicionará sua própria assinatura ao recebê-lo.
        let mut atestado = AtestadoVigencia {
            device_pub: solicitacao.device_pub,
            dono_id: identidade.dono_id.clone(),
            papel: solicitacao.papel,
            capacidades,
            emitido_em: agora_secs,
            expira_em: agora_secs + solicitacao.papel.teto_vigencia_segs(),
            cabeca_log: novo_estado.cabeca_log,
            assinaturas: Vec::new(),
        };
        assinar_atestado(&mut atestado, &chave_admin);

        let workspaces: Vec<WorkspaceCatalogo> = cat
            .listar_workspaces()?
            .into_iter()
            .filter(|b| match solicitacao.papel {
                PapelDispositivo::Par => true,
                PapelDispositivo::Companion => workspaces_autorizados
                    .iter()
                    .any(|a| a.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE).unwrap_or(a) == b.workspace_id),
                PapelDispositivo::Librarian => false,
            })
            .collect();
        let atestados_pares: Vec<AtestadoVigencia> = atestados_ativos.into_values().collect();
        let pares_enderecos: BTreeMap<String, Vec<String>> =
            if solicitacao.papel == PapelDispositivo::Companion {
                let id_local = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
                    .map(|d| d.device_id)
                    .unwrap_or_default();
                self.pares_rede_para_companion_sync(&id_local, &[], &[])
                    .into_iter()
                    .filter(|p| !p.enderecos.is_empty())
                    .map(|p| (p.device_id, p.enderecos))
                    .collect()
            } else {
                BTreeMap::new()
            };
        let payload_extra = serde_json::to_vec(&PayloadExtraBoasVindas {
            identidade: identidade.clone(),
            log_eventos,
            workspaces,
            atestados: atestados_pares,
            pares_enderecos,
        })
        .map_err(|e| ErroRede::FormatoInvalido(format!("erro serializando payload_extra: {e}")))?;

        let enderecos_pares: Vec<String> = self
            .enderecos_ouvintes()
            .into_iter()
            .map(|a| a.to_string())
            .collect();

        let boas_vindas = PacoteBoasVindas {
            dono_id: identidade.dono_id,
            atestado: Some(atestado),
            envelopes: envelopes_novos,
            enderecos_pares,
            payload_extra,
        };
        let emitida = DelegacaoEmitida {
            device_pub_hex: hex_minusculo(&solicitacao.device_pub),
        };
        Ok((boas_vindas, emitida))
    }

    fn validar_ips_explicitos(&self, lista: &[String]) -> ResRede<Vec<IpAddr>> {
        let mut out = Vec::with_capacity(lista.len());
        for s in lista {
            let trimmed = s.trim();
            let ip: IpAddr = trimmed.parse().map_err(|_| {
                ErroRede::Invalido(format!("endereço IP de interface inválido: '{trimmed}'"))
            })?;
            if ip.is_unspecified() {
                return Err(ErroRede::Invalido(format!(
                    "escuta cega em {ip} é proibida; selecione interfaces privadas explícitas"
                )));
            }
            let permitido = classificar_ip_privado(ip).is_some()
                || (self.permitir_loopback_teste && ip.is_loopback());
            if !permitido {
                return Err(ErroRede::Invalido(format!(
                    "endereço {ip} não pertence a uma interface privada elegível (LAN/Tailscale)"
                )));
            }
            if !out.contains(&ip) {
                out.push(ip);
            }
        }
        Ok(out)
    }

    fn resolver_e_validar_interfaces(&self, lista: &[String]) -> ResRede<Vec<IpAddr>> {
        if !lista.is_empty() {
            return self.validar_ips_explicitos(lista);
        }
        if self.permitir_loopback_teste {
            return Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        }
        // C2: Quando omitidas, seleciona APENAS interfaces com `padrao_selecionada == true`
        // (nunca CGNAT, bridges virtuais docker/virbr/br-* nem fe80::!).
        let detectadas: Vec<IpAddr> = listar_interfaces_privadas()?
            .into_iter()
            .filter(|i| i.padrao_selecionada)
            .map(|i| i.ip)
            .collect();
        if detectadas.is_empty() {
            return Err(ErroRede::Invalido(
                "nenhuma interface LAN ou Tailscale padrão detectada; selecione explicitamente as interfaces desejadas".into(),
            ));
        }
        Ok(detectadas)
    }

    // ---------- Motor P1 no `canal_urgente` (catálogo + watermarks + lotes + push ao vivo) ----------

    /// Lista canais `Urgente` normais em ordem determinística: fontes (`Par > Librarian`,
    /// LAN > RTT > `device_pub`) via [`ordenar_fontes_sync`], seguidas de eventuais `Companion`
    /// conectados (para push de bancadas autorizadas) também em ordem determinística.
    fn listar_canais_urgentes_normais(&self) -> Vec<([u8; 32], mpsc::Sender<Vec<u8>>)> {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        let mut candidatos: Vec<FonteSync> = Vec::new();
        let mut companions: Vec<([u8; 32], bool)> = Vec::new();
        let mut senders: HashMap<[u8; 32], mpsc::Sender<Vec<u8>>> = HashMap::new();

        for (&pk, lista) in mapa.iter() {
            let Some(c) = lista
                .iter()
                .find(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
            else {
                continue;
            };
            let rota_lan = c.rota == "lan";
            let rtt_ms = if rota_lan { 1 } else { 20 };
            senders.insert(pk, c.tx_enviar.clone());
            if c.papel == PapelDispositivo::Companion {
                companions.push((pk, rota_lan));
            } else {
                candidatos.push(FonteSync {
                    device_pub: pk,
                    papel: c.papel,
                    rota_lan,
                    rtt_ms,
                });
            }
        }

        let mut ordenados: Vec<([u8; 32], mpsc::Sender<Vec<u8>>)> = ordenar_fontes_sync(&candidatos)
            .into_iter()
            .filter_map(|f| senders.remove(&f.device_pub).map(|tx| (f.device_pub, tx)))
            .collect();
        companions.sort_by_key(|(pk, rota_lan)| (!*rota_lan, *pk));
        for (pk, _) in companions {
            if let Some(tx) = senders.remove(&pk) {
                ordenados.push((pk, tx));
            }
        }
        ordenados
    }

    /// Lista canais `Urgente` elegíveis para sincronização do **Cofre** em ordem determinística:
    /// aceita estritamente [`PapelDispositivo::Par`] via [`ordenar_fontes_sync_cofre`].
    fn listar_canais_urgentes_cofre_normais(&self) -> Vec<([u8; 32], mpsc::Sender<Vec<u8>>)> {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        let mut candidatos: Vec<FonteSync> = Vec::new();
        let mut senders: HashMap<[u8; 32], mpsc::Sender<Vec<u8>>> = HashMap::new();

        for (&pk, lista) in mapa.iter() {
            let Some(c) = lista
                .iter()
                .find(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
            else {
                continue;
            };
            let rota_lan = c.rota == "lan";
            let rtt_ms = if rota_lan { 1 } else { 20 };
            senders.insert(pk, c.tx_enviar.clone());
            candidatos.push(FonteSync {
                device_pub: pk,
                papel: c.papel,
                rota_lan,
                rtt_ms,
            });
        }

        ordenar_fontes_sync_cofre(&candidatos)
            .into_iter()
            .filter_map(|f| senders.remove(&f.device_pub).map(|tx| (f.device_pub, tx)))
            .collect()
    }

    async fn iniciar_sync_p1_em_conexao(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) {
        let g_cat = Arc::clone(self);
        let pedido_cat = tokio::task::spawn_blocking(move || {
            g_cat.preparar_pedido_catalogo_sync(par_pub)
        })
        .await;

        match pedido_cat {
            Ok(Ok(Some(msg))) => {
                if let Ok(bytes) = serde_json::to_vec(&msg) {
                    let _ = tx_out.send(bytes).await;
                }
            }
            Ok(Ok(None)) => {
                // Par ou nó local não troca catálogo (ex.: Companion com bancadas autorizadas):
                // dispara diretamente `WatermarksPedido` para as bancadas autorizadas.
                self.enviar_watermarks_para_par(par_pub, tx_out, None).await;
            }
            _ => {}
        }
    }

    async fn enviar_watermarks_para_par(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        tx_out: &mpsc::Sender<Vec<u8>>,
        filtro_workspace: Option<String>,
    ) {
        let g = Arc::clone(self);
        let Ok(Ok(pedidos)) = tokio::task::spawn_blocking(move || {
            g.montar_watermarks_pedidos_para_par_sync(par_pub, filtro_workspace.as_deref())
        })
        .await
        else {
            return;
        };
        for msg in pedidos {
            let bid_opt = match &msg {
                MensagemP1::WatermarksPedido { workspace_id, .. } => Some(workspace_id.clone()),
                _ => None,
            };
            if let Some(ref bid) = bid_opt {
                self.watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((par_pub, bid.clone()));
            }
            if let Ok(bytes) = serde_json::to_vec(&msg)
                && tx_out.send(bytes).await.is_err()
                && let Some(bid) = bid_opt
            {
                self.watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(par_pub, bid));
            }
        }
    }

    fn limpar_em_voo(&self, par_pub: &[u8; 32], workspace_id: &str) {
        self.ultimo_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(*par_pub, workspace_id.to_string()));
    }

    /// `true` se `tx` não pertence a nenhuma conexão urgente vigente do par: a conexão foi
    /// substituída (desempate anti-ping-pong / rediscagem) ou já caiu.
    fn canal_urgente_obsoleto(&self, par_pub: &[u8; 32], tx: &mpsc::Sender<Vec<u8>>) -> bool {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        !mapa.get(par_pub).is_some_and(|lista| {
            lista.iter().any(|c| {
                c.canal == CanalTransporte::Urgente
                    && !c.somente_renovacao
                    && c.tx_enviar.same_channel(tx)
            })
        })
    }

    /// Envia um lote P1 cujo "em voo" já foi reservado e fecha a corrida com a troca de conexão.
    ///
    /// A reserva (`ReservaEmVoo`) é feita num `spawn_blocking` e o `tx` é uma foto do canal de
    /// antes dela. Se uma conexão nova do mesmo par substitui a antiga nesse intervalo, a limpeza
    /// do "em voo" feita no registro da conexão nova já passou, o lote vai para um canal
    /// condenado e o `em_voo` fica preso: o handshake da conexão nova não consegue reservar de
    /// novo (`atual > desde_seq`) e a bancada nunca mais converge. Por isso, depois do envio,
    /// confere se o canal ainda é o vigente; se não for, libera o "em voo" e reagenda o push,
    /// que sai pela conexão vigente. A ordem (reservar → enviar → conferir) cobre os dois
    /// intercalamentos possíveis com o registro da conexão nova (troca antes ou depois da
    /// conferência), porque o registro troca a conexão e só então limpa o "em voo".
    ///
    /// Retorna `false` se o lote não ficou em voo num canal válido.
    async fn enviar_lote_p1_reservado(
        &self,
        par_pub: [u8; 32],
        tx: &mpsc::Sender<Vec<u8>>,
        lote: SyncOpsLote,
    ) -> bool {
        let workspace_id = lote.workspace_id.clone();
        let enviado = match serde_json::to_vec(&MensagemP1::SyncOpsLote(lote)) {
            Ok(bytes) => tx.send(bytes).await.is_ok(),
            Err(_) => false,
        };
        if !enviado {
            self.limpar_em_voo(&par_pub, &workspace_id);
            return false;
        }
        if self.canal_urgente_obsoleto(&par_pub, tx) {
            self.limpar_em_voo(&par_pub, &workspace_id);
            self.notificar_workspace_sujo(&workspace_id);
            return false;
        }
        true
    }

    fn limpar_cofre_em_voo(&self, par_pub: &[u8; 32], workspace_id: &str) {
        self.cofre_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(*par_pub, workspace_id.to_string()));
    }

    async fn enviar_watermarks_cofre_para_par(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        tx_out: &mpsc::Sender<Vec<u8>>,
        filtro_workspace: Option<String>,
    ) {
        let g = Arc::clone(self);
        let Ok(Ok(pedidos)) = tokio::task::spawn_blocking(move || {
            g.montar_watermarks_cofre_pedidos_para_par_sync(par_pub, filtro_workspace.as_deref())
        })
        .await
        else {
            return;
        };
        for msg in pedidos {
            let bid_opt = match &msg {
                MensagemP1::CofreWatermarksPedido { workspace_id, .. } => Some(workspace_id.clone()),
                _ => None,
            };
            if let Some(ref bid) = bid_opt {
                self.cofre_watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert((par_pub, bid.clone()));
            }
            if let Ok(bytes) = serde_json::to_vec(&msg)
                && tx_out.send(bytes).await.is_err()
                && let Some(bid) = bid_opt
            {
                self.cofre_watermarks_pedidos_em_aberto
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(par_pub, bid));
            }
        }
    }

    /// Trata um quadro [`MensagemP1`] recebido no `canal_urgente`.
    /// Retorna `true` se a conexão deve ser derrubada imediatamente (ex.: dispositivo revogado).
    async fn tratar_mensagem_p1(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        msg: MensagemP1,
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) -> bool {
        // Companion v0.6.0: só o catálogo restrito passa; todo P1 de dados (bancada, cofre, chat) é recusado.
        if self.par_eh_companion_conectado(&par_pub)
            && !matches!(
                msg,
                MensagemP1::CatalogoSyncPedido { .. } | MensagemP1::CatalogoSyncResposta(_)
            )
        {
            if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                mensagem: "dispositivo companion não está autorizado ao protocolo P1 de dados".into(),
            }) {
                let _ = tx_out.send(b).await;
            }
            return false;
        }
        match msg {
            MensagemP1::CatalogoSyncPedido {
                ultimo_seq_log,
                hash_cabeca,
                versao_catalogo,
            } => {
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_catalogo_sync_pedido_sync(
                        par_pub,
                        ultimo_seq_log,
                        hash_cabeca,
                        versao_catalogo,
                    )
                })
                .await
                {
                    Ok(Ok(Some(resp))) => {
                        if let Ok(bytes) = serde_json::to_vec(&resp) {
                            let _ = tx_out.send(bytes).await;
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        return derrubar;
                    }
                    Err(_) => {}
                }
                false
            }

            MensagemP1::CatalogoSyncResposta(selado) => {
                let versao_cat_par = selado.chave_versao;
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_catalogo_sync_resposta_sync(par_pub, selado)
                })
                .await
                {
                    Ok(Ok(ef)) => {
                        if ef.res.anel_atualizado {
                            self.atualizar_identidade_runtime_e_descoberta(ef.nova_k_rede).await;
                        }
                        if !ef.res.dispositivos_derrubar.is_empty() {
                            self.derrubar_dispositivos_revogados(&ef.res.dispositivos_derrubar);
                            if ef.res.dispositivos_derrubar.contains(&par_pub) {
                                return true;
                            }
                        }
                        if ef.res.fork_detectado {
                            self.emitir_tela(json!({
                                "acao": "rede",
                                "evento": "sinal_atencao",
                                "motivo": ef.res.motivo_fork.unwrap_or_else(|| "fork detectado no log de dispositivos".into()),
                            }));
                        }
                        // A1: Em `RebaseDisjunto`, devolve a cadeia vencedora (ou cadeia já rebaseada
                        // com nossos `Rotacionar` locais no topo) usando a versão de `K_catalogo` em
                        // carência do par para convergir sem fork nem suspensão!
                        if ef.precisa_push_catalogo_volta {
                            let g_push = Arc::clone(self);
                            if let Ok(Ok(Some(resp))) = tokio::task::spawn_blocking(move || {
                                g_push.tratar_catalogo_sync_pedido_sync(
                                    par_pub,
                                    0,
                                    None,
                                    versao_cat_par,
                                )
                            })
                            .await
                                && let Ok(bytes) = serde_json::to_vec(&resp)
                            {
                                let _ = tx_out.send(bytes).await;
                            }
                        }
                        if ef.precisa_broadcast_catalogo {
                            let excluir = ef.precisa_push_catalogo_volta.then_some(par_pub);
                            self.notificar_catalogo_broadcast(excluir);
                        }
                        if !ef.res.rebase_disjunto_vencedor_local {
                            // Após o catálogo convergir (chaves e bancadas conciliadas), inicia
                            // troca de watermarks P1 e de Cofre para todas as bancadas sincronizáveis.
                            self.enviar_watermarks_para_par(par_pub, tx_out, None).await;
                            self.enviar_watermarks_cofre_para_par(par_pub, tx_out, None)
                                .await;
                            // só vai a quem anunciou `suporta_sync_chat` (a função confere)
                            self.enviar_watermarks_chat_para_par(par_pub, tx_out, None)
                                .await;
                        }
                        false
                    }
                    Ok(Err(e)) => {
                        let derrubar = matches!(
                            e,
                            ErroRede::DispositivoRevogado(_) | ErroRede::ConflitoLog(_)
                        );
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        derrubar
                    }
                    Err(_) => false,
                }
            }

            MensagemP1::WatermarksPedido {
                workspace_id,
                meu_ultimo_hlc,
                poda_epoca,
                poda_cutoff_hlc,
                encarnacao_id,
                ..
            } => {
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_watermarks_pedido_sync(
                        par_pub,
                        &workspace_id,
                        &meu_ultimo_hlc,
                        poda_epoca,
                        &poda_cutoff_hlc,
                        &encarnacao_id,
                    )
                })
                .await
                {
                    Ok(Ok(Some(res_wm))) => {
                        if let Ok(bytes) = serde_json::to_vec(&res_wm.resposta) {
                            let _ = tx_out.send(bytes).await;
                        }
                        if let Some(pedido_rev) = res_wm.pedido_reverso
                            && let Ok(bytes) = serde_json::to_vec(&pedido_rev)
                            && tx_out.send(bytes).await.is_err()
                            && let MensagemP1::WatermarksPedido { workspace_id, .. } = pedido_rev
                        {
                            self.watermarks_pedidos_em_aberto
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&(par_pub, workspace_id));
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        return derrubar;
                    }
                    Err(_) => {}
                }
                false
            }

            MensagemP1::WatermarksResposta {
                workspace_id,
                seq_alvo_congelado,
                ultimo_seq_que_tenho_de_ti,
                poda_epoca,
                poda_cutoff_hlc,
                precisa_rebase,
                workspace_ausente,
                encarnacao_id,
            } => {
                // Desacoplado da conexão: reservar o "em voo" (no `spawn_blocking`) e enviar o lote
                // precisam ser uma unidade. Se a conexão for abortada (substituída por outra do
                // mesmo par) no meio, este task termina sozinho e limpa o "em voo" (ver
                // `enviar_lote_p1_reservado`); a thread bloqueante não é cancelável e, sem isso,
                // deixaria a reserva presa sem lote enviado.
                let g = Arc::clone(self);
                let tx = tx_out.clone();
                tokio::spawn(async move {
                    let bid_ev = workspace_id.clone();
                    let g_blk = Arc::clone(&g);
                    match tokio::task::spawn_blocking(move || {
                        g_blk.tratar_watermarks_resposta_sync(
                            par_pub,
                            &workspace_id,
                            seq_alvo_congelado,
                            ultimo_seq_que_tenho_de_ti,
                            poda_epoca,
                            &poda_cutoff_hlc,
                            precisa_rebase,
                            workspace_ausente,
                            &encarnacao_id,
                        )
                    })
                    .await
                    {
                        Ok(Ok(ef_wm)) => {
                            if let Some(lote) = ef_wm.proximo_lote {
                                g.enviar_lote_p1_reservado(par_pub, &tx, lote).await;
                            }
                            if ef_wm.workspace_ausente {
                                let p1_em_dia = g.p1_em_dia_atual_async().await;
                                g.emitir_tela(json!({
                                    "acao": "rede",
                                    "evento": "sync_p1",
                                    "bancada_id": bid_ev,
                                    "p1_em_dia": p1_em_dia,
                                    "conflitos_salvos": 0,
                                }));
                            } else if let Some(fronteira) = ef_wm.fronteira
                                && fronteira.em_dia
                            {
                                if let Ok(bytes) =
                                    serde_json::to_vec(&MensagemP1::FronteiraP1(fronteira))
                                {
                                    let _ = tx.send(bytes).await;
                                }
                                let p1_em_dia = g.p1_em_dia_atual_async().await;
                                g.emitir_tela(json!({
                                    "acao": "rede",
                                    "evento": "sync_p1",
                                    "bancada_id": bid_ev,
                                    "p1_em_dia": p1_em_dia,
                                    "conflitos_salvos": 0,
                                }));
                            }
                            false
                        }
                        Ok(Err(e)) => {
                            let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                            if let Ok(b) =
                                serde_json::to_vec(&MensagemControleRede::ErroControle {
                                    mensagem: e.to_string(),
                                })
                            {
                                let _ = tx.send(b).await;
                            }
                            derrubar
                        }
                        Err(_) => false,
                    }
                })
                .await
                .unwrap_or(false)
            }

            MensagemP1::SyncOpsLote(lote) => {
                let bid_lote = lote.workspace_id.clone();
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_sync_ops_lote_sync(par_pub, lote)
                })
                .await
                {
                    Ok(Ok(Some(ef))) => {
                        let ack = MensagemP1::SyncAck {
                            workspace_id: ef.workspace_id.clone(),
                            ate_seq: ef.res.ate_seq,
                            ultimo_hlc: ef.res.ultimo_hlc.clone(),
                            aplicadas: ef.res.aplicadas,
                            enfileiradas_inbox: ef.res.enfileiradas_inbox,
                            conflitos_salvos: ef.res.conflitos_salvos,
                        };
                        if let Ok(bytes) = serde_json::to_vec(&ack) {
                            let _ = tx_out.send(bytes).await;
                        }
                        if let Ok(bytes) =
                            serde_json::to_vec(&MensagemP1::FronteiraP1(ef.fronteira.clone()))
                        {
                            let _ = tx_out.send(bytes).await;
                        }
                        // Relay multi-hop (A → B → C): propaga ops novas aos demais pares online
                        // sem devolver para o remetente `par_pub`.
                        if ef.res.aplicadas > 0 {
                            self.notificar_workspace_para_relay(&ef.workspace_id, par_pub);
                        }
                        let p1_em_dia = self.p1_em_dia_atual_async().await;
                        self.emitir_tela(json!({
                            "acao": "rede",
                            "evento": "sync_p1",
                            "bancada_id": ef.workspace_id,
                            "p1_em_dia": p1_em_dia,
                            "conflitos_salvos": ef.res.conflitos_salvos,
                            "aplicadas": ef.res.aplicadas,
                        }));
                        false
                    }
                    Ok(Ok(None)) => {
                        // Selective Sync: bancada desabilitada localmente — informa `bancada_ausente`
                        // sem erro e sem emitir ACK falso, mantendo `p1_em_dia` íntegro no par!
                        let ausente = MensagemP1::WatermarksResposta {
                            workspace_id: bid_lote,
                            seq_alvo_congelado: 0,
                            ultimo_seq_que_tenho_de_ti: 0,
                            poda_epoca: 0,
                            poda_cutoff_hlc: String::new(),
                            precisa_rebase: false,
                            workspace_ausente: true,
                            encarnacao_id: String::new(),
                        };
                        if let Ok(bytes) = serde_json::to_vec(&ausente) {
                            let _ = tx_out.send(bytes).await;
                        }
                        false
                    }
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        derrubar
                    }
                    Err(_) => false,
                }
            }

            MensagemP1::SyncAck {
                workspace_id,
                ate_seq,
                conflitos_salvos,
                ..
            } => {
                // Desacoplado da conexão pelo mesmo motivo de `WatermarksResposta`: é o caso em que
                // o Companion/par confirma um lote e a conexão é substituída logo em seguida.
                let g = Arc::clone(self);
                let tx = tx_out.clone();
                let _ = tokio::spawn(async move {
                    let bid_ev = workspace_id.clone();
                    let g_blk = Arc::clone(&g);
                    if let Ok(Ok(proximo_lote_opt)) = tokio::task::spawn_blocking(move || {
                        g_blk.tratar_sync_ack_sync(par_pub, &workspace_id, ate_seq)
                    })
                    .await
                    {
                        if let Some(proximo_lote) = proximo_lote_opt {
                            g.enviar_lote_p1_reservado(par_pub, &tx, proximo_lote).await;
                        }
                        let p1_em_dia = g.p1_em_dia_atual_async().await;
                        g.emitir_tela(json!({
                            "acao": "rede",
                            "evento": "sync_p1",
                            "bancada_id": bid_ev,
                            "p1_em_dia": p1_em_dia,
                            "conflitos_salvos": conflitos_salvos,
                        }));
                    }
                })
                .await;
                false
            }

            MensagemP1::FronteiraP1(fronteira) => {
                let p1_em_dia = self.p1_em_dia_atual_async().await;
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "sync_p1",
                    "bancada_id": fronteira.workspace_id,
                    "p1_em_dia": p1_em_dia,
                    "conflitos_salvos": 0,
                }));
                false
            }

            MensagemP1::CofreWatermarksPedido {
                workspace_id,
                meu_ultimo_hlc,
                poda_epoca,
                poda_cutoff_hlc,
                encarnacao_id,
                ..
            } => {
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_cofre_watermarks_pedido_sync(
                        par_pub,
                        &workspace_id,
                        &meu_ultimo_hlc,
                        poda_epoca,
                        &poda_cutoff_hlc,
                        &encarnacao_id,
                    )
                })
                .await
                {
                    Ok(Ok(Some(res_wm))) => {
                        if let Ok(bytes) = serde_json::to_vec(&res_wm.resposta) {
                            let _ = tx_out.send(bytes).await;
                        }
                        if let Some(pedido_rev) = res_wm.pedido_reverso
                            && let Ok(bytes) = serde_json::to_vec(&pedido_rev)
                            && tx_out.send(bytes).await.is_err()
                            && let MensagemP1::CofreWatermarksPedido { workspace_id, .. } = pedido_rev
                        {
                            self.cofre_watermarks_pedidos_em_aberto
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&(par_pub, workspace_id));
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        return derrubar;
                    }
                    Err(_) => {}
                }
                false
            }

            MensagemP1::CofreWatermarksResposta {
                workspace_id,
                seq_alvo_congelado,
                ultimo_seq_que_tenho_de_ti,
                poda_epoca,
                poda_cutoff_hlc,
                precisa_rebase,
                cofre_ausente,
                encarnacao_id,
            } => {
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_cofre_watermarks_resposta_sync(
                        par_pub,
                        &workspace_id,
                        seq_alvo_congelado,
                        ultimo_seq_que_tenho_de_ti,
                        poda_epoca,
                        &poda_cutoff_hlc,
                        precisa_rebase,
                        cofre_ausente,
                        &encarnacao_id,
                    )
                })
                .await
                {
                    Ok(Ok(Some(lote))) => {
                        let bid_lote = lote.workspace_id.clone();
                        if let Ok(bytes) = serde_json::to_vec(&MensagemP1::from(lote))
                            && tx_out.send(bytes).await.is_err()
                        {
                            self.limpar_cofre_em_voo(&par_pub, &bid_lote);
                        }
                        false
                    }
                    Ok(Ok(None)) => false,
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        derrubar
                    }
                    Err(_) => false,
                }
            }

            MensagemP1::CofreOpsLote {
                workspace_id,
                chave_versao,
                seq_inicio,
                seq_fim,
                mais_disponiveis,
                ops,
            } => {
                let lote = LoteCofre {
                    workspace_id,
                    chave_versao,
                    seq_inicio,
                    seq_fim,
                    mais_disponiveis,
                    ops,
                };
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_cofre_ops_lote_sync(par_pub, lote)
                })
                .await
                {
                    Ok(Ok(Some(ef))) => {
                        let ack = MensagemP1::CofreAck {
                            workspace_id: ef.workspace_id.clone(),
                            ate_seq: ef.ate_seq,
                            ultimo_hlc: ef.ultimo_hlc,
                            aplicadas: ef.aplicadas,
                        };
                        if let Ok(bytes) = serde_json::to_vec(&ack) {
                            let _ = tx_out.send(bytes).await;
                        }
                        if ef.aplicadas > 0 {
                            self.notificar_cofre_para_relay(&ef.workspace_id, par_pub);
                        }
                        false
                    }
                    Ok(Ok(None)) => false,
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        derrubar
                    }
                    Err(_) => false,
                }
            }

            MensagemP1::CofreAck {
                workspace_id,
                ate_seq,
                ..
            } => {
                let g = Arc::clone(self);
                match tokio::task::spawn_blocking(move || {
                    g.tratar_cofre_ack_sync(par_pub, &workspace_id, ate_seq)
                })
                .await
                {
                    Ok(Ok(Some(proximo_lote))) => {
                        let bid_lote = proximo_lote.workspace_id.clone();
                        if let Ok(bytes) = serde_json::to_vec(&MensagemP1::from(proximo_lote))
                            && tx_out.send(bytes).await.is_err()
                        {
                            self.limpar_cofre_em_voo(&par_pub, &bid_lote);
                        }
                        false
                    }
                    Ok(Ok(None)) => false,
                    Ok(Err(e)) => {
                        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e.to_string(),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                        derrubar
                    }
                    Err(_) => false,
                }
            }

            // Sync de chat por canal (`K_canal_vN`): o motor vive em `sync_chat.rs`. Quadro de entrada nunca é
            // barrado por `par_suporta_sync_chat`: quem o manda já falou de chat; só o que SAI exige o anúncio.
            MensagemP1::ChatWatermarksPedido { canal_uuid, encarnacao_id, .. } => {
                // Desacoplado da conexão: `marcar_pedido` do pedido reverso e o envio precisam ser uma unidade
                // cancel-safe caso a conexão seja substituída no meio (mesmo padrão de `a851db2`).
                let g = Arc::clone(self);
                let tx = tx_out.clone();
                tokio::spawn(async move {
                    let res = g
                        .com_ctx_chat(par_pub, move |g, ctx| {
                            sync_chat::tratar_watermarks_pedido(&g.sync_chat, ctx, &canal_uuid, &encarnacao_id)
                        })
                        .await;
                    match res {
                        Ok(Some(r)) => {
                            if let Ok(b) = serde_json::to_vec(&r.resposta) {
                                let _ = tx.send(b).await;
                            }
                            if let Some(rev) = r.pedido_reverso {
                                g.enviar_chat_watermarks_pedido(par_pub, &tx, rev).await;
                            }
                            false
                        }
                        Ok(None) => false,
                        Err(e) => g.erro_chat_p1(&tx, e).await,
                    }
                })
                .await
                .unwrap_or(false)
            }
            MensagemP1::ChatWatermarksResposta {
                canal_uuid,
                ultimo_seq_que_tenho_de_ti,
                canal_ausente,
                encarnacao_id,
                ..
            } => {
                // Desacoplado da conexão: reservar o "em voo" (no `spawn_blocking`) e enviar o lote
                // precisam ser uma unidade cancel-safe (ver `enviar_lote_chat_reservado`).
                let g = Arc::clone(self);
                let tx = tx_out.clone();
                tokio::spawn(async move {
                    let res = g
                        .com_ctx_chat(par_pub, move |g, ctx| {
                            sync_chat::tratar_watermarks_resposta(
                                &g.sync_chat,
                                ctx,
                                &canal_uuid,
                                ultimo_seq_que_tenho_de_ti,
                                canal_ausente,
                                &encarnacao_id,
                            )
                        })
                        .await;
                    match res {
                        Ok(Some(Some(lote))) => {
                            g.enviar_lote_chat_reservado(par_pub, &tx, lote).await;
                            false
                        }
                        Ok(_) => false,
                        Err(e) => g.erro_chat_p1(&tx, e).await,
                    }
                })
                .await
                .unwrap_or(false)
            }
            MensagemP1::ChatOpsLote {
                canal_uuid,
                chave_versao,
                seq_inicio,
                seq_fim,
                mais_disponiveis,
                ops,
            } => {
                let lote = LoteChat { canal_uuid, chave_versao, seq_inicio, seq_fim, mais_disponiveis, ops };
                let canal = lote.canal_uuid.clone();
                let res = self
                    .com_ctx_chat(par_pub, move |g, ctx| sync_chat::tratar_ops_lote(&g.sync_chat, ctx, &lote))
                    .await;
                match res {
                    Ok(Some(ef)) => {
                        if let Ok(b) = serde_json::to_vec(&ef.ack) {
                            let _ = tx_out.send(b).await;
                        }
                        for sinal in &ef.sinais {
                            self.emitir_tela(json!({
                                "acao": "rede",
                                "evento": "sinal_atencao",
                                "tipo": "pedido_ajuda_chat",
                                "motivo": sinal.resumo,
                                "entidade_uuid": sinal.entidade_uuid,
                            }));
                        }
                        if ef.aplicadas > 0 {
                            // quem mais está ligado a nós (A -> B -> C) também recebe o que veio de A
                            self.enviar_sinal_chat(Some(&canal), Some(par_pub));
                            let p1_em_dia = self.p1_em_dia_atual_async().await;
                            self.emitir_tela(json!({
                                "acao": "rede",
                                "evento": "sync_chat",
                                "canal_uuid": canal,
                                "aplicadas": ef.aplicadas,
                                "p1_em_dia": p1_em_dia,
                            }));
                        }
                        false
                    }
                    Ok(None) => false,
                    Err(e) => self.erro_chat_p1(tx_out, e).await,
                }
            }
            MensagemP1::ChatAck { canal_uuid, ate_seq, .. } => {
                // Desacoplado da conexão pelo mesmo motivo de `ChatWatermarksResposta`.
                let g = Arc::clone(self);
                let tx = tx_out.clone();
                tokio::spawn(async move {
                    let res = g
                        .com_ctx_chat(par_pub, move |g, ctx| {
                            sync_chat::tratar_ack(&g.sync_chat, ctx, &canal_uuid, ate_seq)
                        })
                        .await;
                    match res {
                        Ok(Some(Some(lote))) => {
                            g.enviar_lote_chat_reservado(par_pub, &tx, lote).await;
                            false
                        }
                        Ok(_) => false,
                        Err(e) => g.erro_chat_p1(&tx, e).await,
                    }
                })
                .await
                .unwrap_or(false)
            }
        }
    }

    // ---------- chat: colagem com `sync_chat.rs` ----------

    /// Contexto de segurança do sync de chat com `par_pub`: só `Par` ativo (nunca `Companion`/`Librarian`).
    fn carregar_ctx_chat_sync(&self, par_pub: [u8; 32]) -> ResRede<Option<CtxChat>> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(None);
        }
        let cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let estado = cat.reconstruir_estado_atual()?;
        exigir_par_ativo_cofre(&cat, &estado, &anel.device_ed25519_pub(), &par_pub)?;
        let canais_bloqueados: HashSet<String> =
            canais_sem_envelope_vigente(&cat, &estado, &anel)?
                .into_iter()
                .collect();
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        CtxChat::novo(
            identidade.dono_id,
            anel,
            estado,
            dev.device_id,
            par_pub,
            canais_bloqueados,
        )
        .map(Some)
    }

    /// Roda `f` em `spawn_blocking` com o contexto do par. O banco do chat só é tocado lá dentro, sem
    /// nenhum lock do gerente seguro. `None`: a rede ainda não tem identidade/chaves.
    async fn com_ctx_chat<T: Send + 'static>(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        f: impl FnOnce(&RedeGerente, &CtxChat) -> ResRede<T> + Send + 'static,
    ) -> ResRede<Option<T>> {
        let g = Arc::clone(self);
        tokio::task::spawn_blocking(move || match g.carregar_ctx_chat_sync(par_pub)? {
            Some(ctx) => f(&g, &ctx).map(Some),
            None => Ok(None),
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha na tarefa de sync de chat: {e}")))?
    }

    fn liberar_chat_pedido(&self, par_pub: &[u8; 32], canal: &str) {
        self.sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .desmarcar_pedido(par_pub, canal);
    }

    /// Responde um erro de sync de chat ao par. `true` derruba a conexão (dispositivo revogado).
    async fn erro_chat_p1(&self, tx_out: &mpsc::Sender<Vec<u8>>, e: ErroRede) -> bool {
        let derrubar = matches!(e, ErroRede::DispositivoRevogado(_));
        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
            mensagem: e.to_string(),
        }) {
            let _ = tx_out.send(b).await;
        }
        derrubar
    }

    /// Envia um lote de chat cujo "em voo" já foi reservado e fecha a corrida com a troca de conexão,
    /// no molde de [`Self::enviar_lote_p1_reservado`].
    async fn enviar_lote_chat_reservado(
        &self,
        par_pub: [u8; 32],
        tx_out: &mpsc::Sender<Vec<u8>>,
        lote: LoteChat,
    ) -> bool {
        let canal = lote.canal_uuid.clone();
        let enviado = match serde_json::to_vec(&MensagemP1::from(lote)) {
            Ok(bytes) => tx_out.send(bytes).await.is_ok(),
            Err(_) => false,
        };
        if !enviado {
            self.sync_chat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .liberar_em_voo(&par_pub, &canal);
            return false;
        }
        if self.canal_urgente_obsoleto(&par_pub, tx_out) {
            self.sync_chat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .liberar_em_voo(&par_pub, &canal);
            self.notificar_chat_sujo(Some(&canal));
            return false;
        }
        true
    }

    /// Envia um `ChatWatermarksPedido` já marcado em `watermarks_em_aberto`, liberando-o se o canal
    /// falhar ou tiver se tornado obsoleto durante o `spawn_blocking`.
    async fn enviar_chat_watermarks_pedido(
        &self,
        par_pub: [u8; 32],
        tx_out: &mpsc::Sender<Vec<u8>>,
        msg: MensagemP1,
    ) -> bool {
        let canal = match &msg {
            MensagemP1::ChatWatermarksPedido { canal_uuid, .. } => Some(canal_uuid.clone()),
            _ => None,
        };
        let enviado = match serde_json::to_vec(&msg) {
            Ok(bytes) => tx_out.send(bytes).await.is_ok(),
            Err(_) => false,
        };
        if !enviado {
            if let Some(c) = canal {
                self.liberar_chat_pedido(&par_pub, &c);
            }
            return false;
        }
        if self.canal_urgente_obsoleto(&par_pub, tx_out) {
            if let Some(c) = canal {
                self.liberar_chat_pedido(&par_pub, &c);
                self.notificar_chat_sujo(Some(&c));
            }
            return false;
        }
        true
    }

    /// Pede ao par (e só a par v0.5.4+) o ponto em que ele está em cada canal de chat.
    async fn enviar_watermarks_chat_para_par(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        tx_out: &mpsc::Sender<Vec<u8>>,
        filtro_canal: Option<String>,
    ) {
        // par v0.5.3 não conhece `Chat*`: nunca recebe `ChatWatermarksPedido`
        if !self.par_suporta_sync_chat(&par_pub) {
            return;
        }
        let Ok(Some(pedidos)) = self
            .com_ctx_chat(par_pub, move |g, ctx| {
                sync_chat::montar_pedidos_watermarks(&g.sync_chat, ctx, filtro_canal.as_deref())
            })
            .await
        else {
            return;
        };
        for msg in pedidos {
            if !self.enviar_chat_watermarks_pedido(par_pub, tx_out, msg).await && tx_out.is_closed() {
                break;
            }
        }
    }

    /// Garante `K_canal_v1` para os canais de chat novos (customizados e diretas) quando este nó é `Par` admin ativo.
    /// Nunca toca `geral` nem `diretorio` (o bootstrap deles é `semear_canais_padrao`) nem canal `privado_local`
    /// (`listar_canais_sincronizaveis` já o exclui). Criada a chave, o catálogo é anunciado aos pares.
    async fn reconciliar_chaves_canais_chat(self: &Arc<Self>) {
        let g = Arc::clone(self);
        let criou = tokio::task::spawn_blocking(move || g.reconciliar_chaves_canais_chat_sync())
            .await
            .unwrap_or(false);
        if criou {
            self.notificar_catalogo_broadcast(None);
        }
    }

    /// Versão bloqueante de [`Self::reconciliar_chaves_canais_chat`]. `true` se criou alguma chave.
    fn reconciliar_chaves_canais_chat_sync(&self) -> bool {
        {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            if cfg.preferencias.rede.estado != "ativa" {
                return false;
            }
        }
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return false;
        }
        let candidatos = {
            let Ok(cat) = CatalogoDono::abrir(&caminho_cat) else { return false };
            let Ok(Some(identidade)) = cat.obter_identidade() else { return false };
            let Ok(Some(anel)) = self.chaveiro.carregar_anel(&identidade.dono_id) else { return false };
            let Ok(estado) = cat.reconstruir_estado_atual() else { return false };
            if !estado.eh_admin_ativo(&anel.device_ed25519_pub()) {
                return false;
            }
            match sync_chat::canais_sem_chave(&self.sync_chat, &anel) {
                Ok(v) => v,
                Err(_) => return false,
            }
        };
        let mut criou = false;
        for canal in candidatos {
            match self.garantir_chave_canal_interno(&canal, false) {
                Ok((_, true)) => criou = true,
                Ok(_) => {}
                // a chave consta no log mas ainda não chegou aqui: a próxima rodada tenta de novo
                Err(e) => eprintln!("[atelier-rede] aviso: K_canal do canal de chat '{canal}' não criada agora: {e}"),
            }
        }
        criou
    }

    /// Empurra ops novas de chat (de um canal, ou de todos) aos pares `Par` que entendem o sync de chat.
    async fn processar_push_chat(self: &Arc<Self>, filtro_canal: Option<&str>, excluir_par: Option<[u8; 32]>) {
        // canal novo (customizado ou direta) sem `K_canal`: o admin cria a chave e o catálogo a leva aos pares
        self.reconciliar_chaves_canais_chat().await;
        let pares = self.listar_canais_urgentes_cofre_normais();
        let filtro = filtro_canal.map(str::to_string);
        for (par_pub, tx) in pares {
            if excluir_par == Some(par_pub) || !self.par_suporta_sync_chat(&par_pub) {
                continue;
            }
            let f = filtro.clone();
            let Ok(Some(push)) = self
                .com_ctx_chat(par_pub, move |g, ctx| sync_chat::coletar_lotes_push(&g.sync_chat, ctx, f.as_deref()))
                .await
            else {
                continue;
            };
            for lote in push.lotes {
                if !self.enviar_lote_chat_reservado(par_pub, &tx, lote).await && tx.is_closed() {
                    break;
                }
            }
            // canal novo: o par ainda não provou ter a chave, então só se apresenta com o pedido de watermarks
            for msg in push.pedidos {
                if !self.enviar_chat_watermarks_pedido(par_pub, &tx, msg).await && tx.is_closed() {
                    break;
                }
            }
        }
    }

    /// O chat tem ops locais novas (ou alguém avisou, como o `atelier-mcp`): empurra aos pares. Só enfileira
    /// um sinal coalescido (canal sem limite, sem lock do banco): pode ser chamado de qualquer thread.
    /// `None`: todos os canais.
    pub fn notificar_chat_sujo(&self, canal_uuid: Option<&str>) {
        self.enviar_sinal_chat(canal_uuid, None);
    }

    fn enviar_sinal_chat(&self, canal_uuid: Option<&str>, excluir_par: Option<[u8; 32]>) {
        let canal = canal_uuid
            .map(sync_chat::id_canal)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        let guard = self.sujas_tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(SinalSyncLocal::Chat { canal_uuid: canal, excluir_par });
        }
    }

    /// Dá a este nó um `chat.db` só dele (testes com dois nós no mesmo processo). O motor passa a ler e gravar
    /// nessa conexão, e este nó não registra os ganchos globais do chat.
    #[doc(hidden)]
    pub fn usar_chat_isolado_teste(&self, conexao: Connection) {
        self.sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .usar_conexao_isolada(conexao);
    }

    /// A conexão do `chat.db` isolado deste nó (`None` quando usa o global).
    #[doc(hidden)]
    pub fn chat_isolado_teste(&self) -> Option<std::sync::Arc<std::sync::Mutex<Connection>>> {
        self.sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .conexao_isolada()
    }

    /// Quantas ops de chat ainda faltam chegar aos pares online (mais as que esperam dependência).
    pub fn pendencias_chat(&self) -> u64 {
        self.sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pendencias_chat()
    }

    /// Liga o chat à rede (ganchos globais do processo): o notificador de ops locais, o provedor do estado
    /// da rede e o despachante de `chat.chamar`. Guardam só uma referência fraca ao gerente.
    fn registrar_integracao_chat(self: &Arc<Self>) {
        if self
            .sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .eh_isolado()
        {
            return;
        }
        let fraco = Arc::downgrade(self);
        let f_notif = fraco.clone();
        crate::conversa::chat::banco::registrar_notificador_sync(move |canais: Vec<String>| {
            if let Some(g) = f_notif.upgrade() {
                for canal in canais {
                    g.notificar_chat_sujo(Some(&canal));
                }
            }
        });
        let f_estado = fraco.clone();
        crate::conversa::chat::dominio::registrar_provedor_estado_rede(move || {
            f_estado
                .upgrade()
                .map(|g| g.snapshot_estado_rede_chat())
                .unwrap_or_default()
        });
        let handle = tokio::runtime::Handle::current();
        crate::conversa::chat::dominio::registrar_despachante_chamado_remoto(move |pedido| {
            let Some(g) = fraco.upgrade() else {
                return Err(crate::db::Erro::Invalido("a Rede Pessoal está parada".into()));
            };
            handle.spawn(async move {
                match g.enviar_rpc_chat_chamar(pedido).await {
                    Ok(r) if r.ok => {}
                    Ok(r) => eprintln!(
                        "[atelier-rede] chat.chamar recusado: {} ({})",
                        r.erro.unwrap_or_default(),
                        r.codigo.unwrap_or_default()
                    ),
                    Err(e) => eprintln!("[atelier-rede] chat.chamar não saiu: {e}"),
                }
            });
            Ok(())
        });
    }

    /// O que o chat precisa saber da rede agora. Chamado de qualquer thread: não toca o banco do chat.
    fn snapshot_estado_rede_chat(&self) -> crate::conversa::chat::dominio::EstadoRedeChatSnapshot {
        // Rede "pausada" mantém o isolamento de bancadas privadas ativo, evitando misturar
        // membros privados em canais sincronizados enquanto a rede está temporariamente pausada.
        let (rede_ativa, rede_online, bloqueado, ocultas, workspaces_cfg, selecao) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            let r = &cfg.preferencias.rede;
            (
                matches!(r.estado.as_str(), "ativa" | "pausada"),
                r.estado == "ativa",
                r.controle_remoto_bloqueado,
                r.workspaces_ocultos.clone(),
                cfg.workspaces.clone(),
                r.workspaces_sincronizados.is_some(),
            )
        };
        let mut privadas: HashSet<String> = ocultas.into_iter().collect();
        if selecao {
            // Selective Sync ligado: o que não está habilitado aqui também não sai da máquina
            for b in &workspaces_cfg {
                if let Some(bid) = ler_workspace_id_existente(&b.caminho)
                    && !self.workspace_habilitado_localmente(&bid)
                {
                    privadas.insert(bid);
                    privadas.insert(b.caminho.clone());
                }
            }
        }
        let mut nomes_workspaces = HashMap::new();
        let mut pares_online = HashMap::new();
        if rede_ativa {
            let online: Vec<[u8; 32]> = if rede_online {
                let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
                mapa.iter()
                    .filter(|(_, l)| l.iter().any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao))
                    .map(|(pk, _)| *pk)
                    .collect()
            } else {
                Vec::new()
            };
            let caminho_cat = self.caminho_catalogo();
            if caminho_cat.exists()
                && let Ok(cat) = CatalogoDono::abrir(&caminho_cat)
            {
                for pk in online {
                    if let Ok(Some(reg)) = cat.obter_dispositivo(&pk)
                        && reg.papel == PapelDispositivo::Par
                    {
                        pares_online.insert(reg.device_id, reg.nome);
                    }
                }
                if let Ok(lista) = cat.listar_workspaces() {
                    for b in lista {
                        nomes_workspaces.insert(b.workspace_id, b.nome);
                    }
                }
            }
        }
        sync_chat::montar_snapshot_estado_rede(rede_ativa, bloqueado, privadas, pares_online, nomes_workspaces)
    }

    /// Decide e executa um `chat.chamar` recebido de `par_pub` (síncrono: roda em `spawn_blocking`).
    fn tratar_chat_chamar_sync(&self, par_pub: [u8; 32], ped: &PedidoChatChamar<'_>) -> ChatChamarResp {
        let negar = |codigo: &str, erro: String| ChatChamarResp {
            request_uuid: ped.request_uuid.to_string(),
            ok: false,
            codigo: Some(codigo.into()),
            erro: Some(erro),
            duplicata: false,
        };
        let (reg, workspaces_autorizados, bloqueado) = match self.carregar_contexto_par_rpc_sync(&par_pub) {
            Ok(v) => v,
            Err(e) => return negar("nao_autorizado", e.to_string()),
        };
        let dev = match DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier) {
            Ok(d) => d,
            Err(e) => return negar("erro_interno", e.to_string()),
        };
        let caminho = self.localizar_caminho_workspace_por_id(ped.workspace_id);
        let privada = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            let ocultas = &cfg.preferencias.rede.workspaces_ocultos;
            ocultas.iter().any(|o| o == ped.workspace_id)
                || caminho
                    .as_deref()
                    .is_some_and(|c| ocultas.iter().any(|o| workspace::mesmo_caminho(o, c)))
        };
        let amb = AmbienteRpcChat {
            papel: reg.papel,
            par_pub,
            par_device_id: &reg.device_id,
            controle_remoto_bloqueado: bloqueado,
            workspaces_autorizados: &workspaces_autorizados,
            workspace_caminho: caminho,
            workspace_habilitado: self.workspace_habilitado_localmente(ped.workspace_id),
            workspace_privado: privada,
            local: &dev,
        };
        sync_chat::executar_chat_chamar(&amb, ped)
    }

    /// Acha o `Par` ativo `device_id` e a geração do Bastão que a conversa tem aqui.
    /// Se a bancada não está clonada nesta máquina (Selective Sync — agente `situacao: "remota"`),
    /// usa o `executor_geracao` gravado no chamado (0 por padrão) para permitir enviar o RPC ao `Par` executor.
    fn resolver_executor_chat_sync(
        &self,
        executor_device_id: &str,
        workspace_id: &str,
        conversa_uuid: &str,
        chamado_uuid: &str,
    ) -> ResRede<([u8; 32], u64)> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let estado = cat.reconstruir_estado_atual()?;
        let par_pub = estado
            .dispositivos
            .values()
            .find(|r| {
                r.device_id == executor_device_id
                    && r.papel == PapelDispositivo::Par
                    && r.status == EstadoDispositivo::Ativo
            })
            .map(|r| r.device_pub)
            .ok_or_else(|| {
                ErroRede::NaoAutorizado("o executor do chamado não é um Par ativo desta rede".into())
            })?;
        let Some(caminho) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            let acesso = self
                .sync_chat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .acesso();
            let geracao = acesso
                .com(|c| {
                    Ok(c.query_row(
                        "SELECT executor_geracao FROM chamados WHERE uuid = ?1",
                        [chamado_uuid],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()?
                    .unwrap_or(0))
                })
                .unwrap_or(0);
            return Ok((par_pub, geracao.max(0) as u64));
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho), &dev)
            .map_err(|e| ErroRede::Banco(e.to_string()))?;
        let id = crate::conversa::banco::conversa_id_por_uuid(&conn, conversa_uuid)
            .map_err(|e| ErroRede::Banco(e.to_string()))?
            .ok_or_else(|| ErroRede::Invalido(format!("conversa '{conversa_uuid}' não encontrada")))?;
        let geracao = crate::conversa::banco::ler(&conn, id)
            .map_err(|e| ErroRede::Invalido(e.to_string()))?
            .mandatario_geracao;
        Ok((par_pub, geracao.max(0) as u64))
    }

    /// Cliente do `chat.chamar`: leva ao `Par` que detém o Bastão o pedido de acordar o agente de um chamado.
    ///
    /// Só sai para um `Par` online que anunciou `suporta_sync_chat` (par v0.5.3 nunca recebe `ChatChamar`).
    /// Antes do RPC empurra as ops pendentes do canal, para a mensagem e o chamado chegarem primeiro; se o
    /// outro lado ainda não os tem (`nao_encontrado`), repete algumas vezes com o mesmo `request_uuid`
    /// (idempotente: nada roda duas vezes).
    pub async fn enviar_rpc_chat_chamar(
        self: &Arc<Self>,
        pedido: crate::conversa::chat::dominio::PedidoChamadoRemoto,
    ) -> ResRede<ChatChamarResp> {
        let g = Arc::clone(self);
        let (executor, bid, conv, chamado) = (
            pedido.executor_device_id.clone(),
            pedido.workspace_id.clone(),
            pedido.conversa_uuid.clone(),
            pedido.chamado_uuid.clone(),
        );
        let (par_pub, geracao) = tokio::task::spawn_blocking(move || {
            g.resolver_executor_chat_sync(&executor, &bid, &conv, &chamado)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao resolver o executor do chamado: {e}")))??;
        if !self.par_suporta_sync_chat(&par_pub) {
            return Err(ErroRede::Invalido(
                "o computador do agente ainda não entende o chat entre computadores (v0.5.3)".into(),
            ));
        }
        let request_uuid = Uuid::new_v4().to_string();
        let msg = MensagemRpc::ChatChamar {
            request_uuid: request_uuid.clone(),
            canal_uuid: pedido.canal_uuid.clone(),
            mensagem_uuid: pedido.mensagem_uuid.clone(),
            chamado_uuid: pedido.chamado_uuid.clone(),
            agente_uuid: pedido.agente_uuid.clone(),
            workspace_id: pedido.workspace_id.clone(),
            conversa_uuid: pedido.conversa_uuid.clone(),
            geracao_esperada: geracao,
            licenca: pedido.licenca,
        };
        let mut ultima: Option<ChatChamarResp> = None;
        for tentativa in 0..4u32 {
            if tentativa > 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            // a mensagem e o chamado vão antes, no mesmo canal ordenado
            self.processar_push_chat(Some(&pedido.canal_uuid), None).await;
            let (tx, rx) = oneshot::channel();
            self.sync_chat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .registrar_chamada(request_uuid.clone(), par_pub, tx);
            if let Err(e) = self.enviar_rpc_para_par(&par_pub, &msg).await {
                self.sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .esquecer_chamada(&request_uuid);
                return Err(e);
            }
            let resp = match tokio::time::timeout(Duration::from_secs(sync_chat::TIMEOUT_CHAT_CHAMAR_SEGS), rx).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => {
                    return Err(ErroRede::Transporte(
                        "a conexão com o computador do agente caiu antes da resposta".into(),
                    ));
                }
                Err(_) => {
                    self.sync_chat
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .esquecer_chamada(&request_uuid);
                    return Err(ErroRede::Timeout("tempo esgotado aguardando o chat.chamar".into()));
                }
            };
            if resp.ok || resp.codigo.as_deref() != Some("nao_encontrado") {
                return Ok(resp);
            }
            ultima = Some(resp);
        }
        Ok(ultima.unwrap_or(ChatChamarResp {
            request_uuid,
            ok: false,
            codigo: Some("nao_encontrado".into()),
            erro: Some("o chamado ainda não chegou ao computador do agente".into()),
            duplicata: false,
        }))
    }

    async fn processar_push_workspaces(
        self: &Arc<Self>,
        filtro_workspace: Option<&str>,
        excluir_par: Option<[u8; 32]>,
    ) {
        let pares = self.listar_canais_urgentes_normais();
        let filtro_owned = filtro_workspace.map(str::to_string);
        for (par_pub, tx) in pares {
            if excluir_par == Some(par_pub) {
                continue;
            }
            let g = Arc::clone(self);
            let f_clone = filtro_owned.clone();
            let Ok(Ok(lotes)) = tokio::task::spawn_blocking(move || {
                g.coletar_lotes_push_para_par_sync(par_pub, f_clone.as_deref())
            })
            .await
            else {
                continue;
            };
            for lote in lotes {
                if !self.enviar_lote_p1_reservado(par_pub, &tx, lote).await && tx.is_closed() {
                    break;
                }
            }
        }
    }

    async fn processar_push_catalogo(
        self: &Arc<Self>,
        publicar_novas: bool,
        excluir_par: Option<[u8; 32]>,
    ) {
        let g_sync = Arc::clone(self);
        let mudou = tokio::task::spawn_blocking(move || {
            g_sync.sincronizar_workspaces_locais_no_catalogo_sync(publicar_novas)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(false);

        let pares = self.listar_canais_urgentes_normais();
        for (par_pub, tx) in pares {
            if excluir_par == Some(par_pub) && !mudou {
                continue;
            }
            let g = Arc::clone(self);
            if let Ok(Ok(Some(resp))) = tokio::task::spawn_blocking(move || {
                g.montar_push_catalogo_para_par_sync(par_pub)
            })
            .await
                && let Ok(bytes) = serde_json::to_vec(&resp)
            {
                let _ = tx.send(bytes).await;
            }
            // A2: Após enviar catálogo com nova bancada, solicita watermarks no mesmo canal
            // ordenado para que o par estabeleça a fronteira ou responda `bancada_ausente = true`.
            if mudou {
                self.enviar_watermarks_para_par(par_pub, &tx, None).await;
                self.enviar_watermarks_cofre_para_par(par_pub, &tx, None)
                    .await;
            }
        }
    }

    /// Empurra o catálogo (log + envelopes) só aos computadores `Par` conectados, sem acordar o
    /// Companion que acabou de entrar (ele recebe o catálogo quando o hello/os envelopes o pedirem).
    fn agendar_catalogo_so_pares(self: &Arc<Self>) {
        let g = Arc::clone(self);
        tokio::spawn(async move {
            let pares = g.listar_canais_urgentes_normais();
            for (par_pub, tx) in pares {
                let g2 = Arc::clone(&g);
                let eh_par = tokio::task::spawn_blocking(move || {
                    let cat = CatalogoDono::abrir(&g2.caminho_catalogo()).ok()?;
                    let estado = cat.reconstruir_estado_atual().ok()?;
                    Some(
                        estado
                            .dispositivos
                            .get(&par_pub)
                            .is_some_and(|r| r.papel == PapelDispositivo::Par),
                    )
                })
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if !eh_par {
                    continue;
                }
                let g3 = Arc::clone(&g);
                if let Ok(Ok(Some(resp))) =
                    tokio::task::spawn_blocking(move || g3.montar_push_catalogo_para_par_sync(par_pub)).await
                    && let Ok(bytes) = serde_json::to_vec(&resp)
                {
                    let _ = tx.send(bytes).await;
                }
            }
        });
    }

    async fn processar_push_cofres(
        self: &Arc<Self>,
        filtro_workspace: Option<&str>,
        excluir_par: Option<[u8; 32]>,
    ) {
        let pares = self.listar_canais_urgentes_cofre_normais();
        let filtro_owned = filtro_workspace.map(str::to_string);
        for (par_pub, tx) in pares {
            if excluir_par == Some(par_pub) {
                continue;
            }
            let g = Arc::clone(self);
            let f_clone = filtro_owned.clone();
            let Ok(Ok(lotes)) = tokio::task::spawn_blocking(move || {
                g.coletar_lotes_push_cofre_para_par_sync(par_pub, f_clone.as_deref())
            })
            .await
            else {
                continue;
            };
            for lote in lotes {
                let bid_lote = lote.workspace_id.clone();
                if let Ok(bytes) = serde_json::to_vec(&MensagemP1::from(lote))
                    && tx.send(bytes).await.is_err()
                {
                    self.limpar_cofre_em_voo(&par_pub, &bid_lote);
                    break;
                }
            }
        }
    }

    fn preparar_pedido_catalogo_sync(&self, par_pub: [u8; 32]) -> ResRede<Option<MensagemP1>> {
        let caminho = self.caminho_catalogo();
        if !caminho.exists() {
            return Ok(None);
        }
        let cat = CatalogoDono::abrir(&caminho)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let Some((v_cat, _)) = anel.k_catalogo_vigente() else {
            return Ok(None);
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        if estado
            .dispositivos
            .get(&proprio_pub)
            .is_some_and(|r| r.papel == PapelDispositivo::Librarian)
        {
            return Ok(None);
        }
        let Some(reg_par) = estado.dispositivos.get(&par_pub) else {
            return Ok(None);
        };
        if reg_par.status != EstadoDispositivo::Ativo || reg_par.papel != PapelDispositivo::Par {
            return Ok(None);
        }

        let seq = estado.cabeca_log.seq;
        let hash_cabeca = (seq > 0).then_some(estado.cabeca_log.hash);
        Ok(Some(MensagemP1::CatalogoSyncPedido {
            ultimo_seq_log: seq,
            hash_cabeca,
            versao_catalogo: v_cat,
        }))
    }

    fn sincronizar_workspaces_locais_no_catalogo_sync(&self, publicar_novas: bool) -> ResRede<bool> {
        let caminho = self.caminho_catalogo();
        if !caminho.exists() {
            return Ok(false);
        }
        let mut cat = CatalogoDono::abrir(&caminho)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(false);
        };
        let Some(mut anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(false);
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let (workspaces_cfg, cfg_rede) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (cfg.workspaces.clone(), cfg.preferencias.rede.clone())
        };
        let modo_seletivo_explicito = cfg_rede.workspaces_sincronizados.is_some();

        let existentes: HashMap<String, WorkspaceCatalogo> = cat
            .listar_workspaces()?
            .into_iter()
            .map(|b| (b.workspace_id.clone(), b))
            .collect();
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let eh_admin = estado.eh_admin_ativo(&proprio_pub);

        let mut mudou = false;

        for b in &workspaces_cfg {
            let Some(bid) = obter_ou_garantir_workspace_id(&b.caminho, &dev)? else {
                continue;
            };
            if cfg_rede.workspaces_ocultos.iter().any(|o| o == &bid) {
                continue;
            }
            if let Some(mut reg_b) = existentes.get(&bid).cloned() {
                if !workspace_habilitado_em_config(&cfg_rede, &bid) {
                    continue;
                }
                if reg_b.nome != b.nome {
                    // Menor #7: Se existe outra bancada local com o mesmo nome que `reg_b.nome`,
                    // a renomeação remota (ou conflito "pasta_separada") foi recusada localmente
                    // por colisão — NÃO sobrescrever no catálogo com timestamp novo (evita ping-pong)!
                    let recusada_por_colisao = workspaces_cfg.iter().any(|outra| {
                        !workspace::mesmo_caminho(&outra.caminho, &b.caminho)
                            && outra.nome.eq_ignore_ascii_case(&reg_b.nome)
                    });
                    if !recusada_por_colisao {
                        reg_b.nome = b.nome.clone();
                        reg_b.atualizado_em = crate::db::agora();
                        cat.salvar_workspace(&reg_b)?;
                        mudou = true;
                    }
                }
                continue;
            }

            // M8 + Selective Sync: nunca auto-publica bancadas locais quando `bancadas_sincronizadas.is_some()`
            // (modo seletivo explícito — novas bancadas só sobem via `publicar_bancada_local`), nem
            // quando a chamada é apenas renomeação ou a bancada é pré-existente/somente local.
            if modo_seletivo_explicito
                || !publicar_novas
                || !eh_admin
                || eh_workspace_somente_local(&b.caminho)
            {
                continue;
            }
            match crate::db::abrir_conexao_sync(&workspace::banco_da(&b.caminho), &dev) {
                Ok(conn_b) => garantir_semente_p1_sync(&conn_b, &dev, &b.caminho),
                Err(e) => eprintln!(
                    "[atelier-sync] aviso: falha abrindo '{}' para semear sync_ops (será retentado): {e}",
                    b.caminho
                ),
            }

            let estado_atual = cat.reconstruir_estado_atual()?;
            let anel_anterior = anel.clone();
            let k_banc = ChaveSimetrica::gerar_aleatoria()?;
            let k_cofre = ChaveSimetrica::gerar_aleatoria()?;
            anel.k_workspace
                .entry(bid.clone())
                .or_default()
                .insert(1, *k_banc.as_bytes());
            anel.k_cofre_sync
                .entry(bid.clone())
                .or_default()
                .insert(1, *k_cofre.as_bytes());

            let sobreviventes: Vec<RegistroDispositivo> = estado_atual
                .dispositivos
                .values()
                .filter(|r| r.status == EstadoDispositivo::Ativo)
                .cloned()
                .collect();

            let escopo_banc = crate::contratos_v1::escopo_workspace(&bid);
            let escopo_cofre = crate::contratos_v1::escopo_cofre(&bid);
            let mut envelopes = Vec::new();
            selar_para_destinatarios(
                &mut envelopes,
                &escopo_banc,
                1,
                TipoChave::Workspace,
                k_banc.as_bytes(),
                &identidade.r_pub,
                &sobreviventes,
                |r| r.papel == PapelDispositivo::Par,
            )?;
            selar_para_destinatarios(
                &mut envelopes,
                &escopo_cofre,
                1,
                TipoChave::CofreSync,
                k_cofre.as_bytes(),
                &identidade.r_pub,
                &sobreviventes,
                |r| r.papel == PapelDispositivo::Par,
            )?;

            let mut nova_chave_versao = BTreeMap::new();
            nova_chave_versao.insert(escopo_banc, 1);
            nova_chave_versao.insert(escopo_cofre, 1);

            let payload_rot = PayloadRotacionar {
                motivo: Some(format!("nova_bancada:{bid}")),
                nova_chave_versao,
                envelopes_hashes: envelopes.iter().map(|e| e.hash_blake3).collect(),
                envelopes_removidos: Vec::new(),
                substituir_envelopes: false,
            };
            let ev = EventoLogDispositivos::criar_rotacionar(
                estado_atual.cabeca_log.seq + 1,
                estado_atual.cabeca_log.hash,
                &payload_rot,
                &crate::db::agora(),
                &sk,
            )?;
            let nova_banc = WorkspaceCatalogo {
                workspace_id: bid,
                nome: b.nome.clone(),
                chave_versao_vigente: 1,
                chave_versao_cofre: 1,
                atualizado_em: crate::db::agora(),
                metadados_json: "{}".into(),
            };
            // Menor #6: grava chaveiro ANTES do catálogo, com rollback se o commit do catálogo falhar.
            self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
            if let Err(e) = cat.anexar_evento_com_envelopes_e_workspaces(
                &ev,
                &envelopes,
                &[nova_banc],
                agora_unix_secs(),
            ) {
                let _ = self.chaveiro.guardar_anel(&identidade.dono_id, &anel_anterior);
                return Err(e);
            }
            self.invalidar_cache_seguranca_carga();
            mudou = true;
        }

        if mudou {
            self.invalidar_cache_seguranca_carga();
        }
        Ok(mudou)
    }

    fn montar_push_catalogo_para_par_sync(&self, par_pub: [u8; 32]) -> ResRede<Option<MensagemP1>> {
        let caminho = self.caminho_catalogo();
        if !caminho.exists() {
            return Ok(None);
        }
        let cat = CatalogoDono::abrir(&caminho)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let Some((v_cat, _)) = anel.k_catalogo_vigente() else {
            return Ok(None);
        };
        self.tratar_catalogo_sync_pedido_sync(par_pub, 0, None, v_cat)
    }

    fn tratar_catalogo_sync_pedido_sync(
        &self,
        par_pub: [u8; 32],
        ultimo_seq_log: i64,
        hash_cabeca: Option<[u8; 32]>,
        versao_catalogo: u32,
    ) -> ResRede<Option<MensagemP1>> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        if anel.k_catalogo.is_empty() {
            return Ok(None);
        }
        let estado = cat.reconstruir_estado_atual()?;
        if estado.revogados.contains(&par_pub) {
            return Err(ErroRede::DispositivoRevogado(
                "dispositivo solicitante de catálogo está revogado".into(),
            ));
        }
        let Some(reg_par) = estado.dispositivos.get(&par_pub) else {
            return Err(ErroRede::NaoAutorizado(
                "dispositivo solicitante de catálogo desconhecido".into(),
            ));
        };
        if reg_par.status != EstadoDispositivo::Ativo {
            return Err(ErroRede::NaoAutorizado(
                "dispositivo solicitante de catálogo não está ativo".into(),
            ));
        }
        if reg_par.papel == PapelDispositivo::Librarian {
            return Ok(None);
        }

        let autorizadas = workspaces_autorizados_para_par(&cat, &estado, reg_par)?;
        let (mut payload, seq_max_log) = montar_payload_catalogo_sync(
            &cat,
            ultimo_seq_log,
            hash_cabeca,
            reg_par.papel,
            &reg_par.x25519_pub,
            &autorizadas,
        )?;
        // Anuncia exclusivamente os endereços de escuta deste nó (jamais terceiros).
        payload.meus_enderecos = self.coletar_meus_enderecos_anunciaveis();
        // Selective Sync: anuncia apenas as bancadas na rede que este `Par` possui localmente
        // e sincroniza ativamente (nunca bancadas ocultas/privadas).
        let proprio_pub = anel.device_ed25519_pub();
        if estado
            .dispositivos
            .get(&proprio_pub)
            .is_some_and(|r| r.papel == PapelDispositivo::Par)
        {
            payload.meus_workspaces_ativos = self.coletar_meus_workspaces_ativos(&cat);
        }
        let (v_envio, k_cat) = escolher_chave_catalogo_envio(&anel, versao_catalogo)?;
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let selado = selar_catalogo_sync(&payload, &k_cat, v_envio, seq_max_log, &sk)?;
        Ok(Some(MensagemP1::CatalogoSyncResposta(selado)))
    }

    fn tratar_catalogo_sync_resposta_sync(
        &self,
        par_pub: [u8; 32],
        selado: CatalogoSyncSelado,
    ) -> ResRede<EfeitoCatalogoSync> {
        let mut cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede ausente ao receber CatalogoSyncResposta".into())
        })?;
        let mut anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| {
                ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
            })?;
        let anel_anterior = anel.clone();
        let estado = cat.reconstruir_estado_atual()?;

        let k_cat_map: BTreeMap<u32, ChaveSimetrica> = anel
            .k_catalogo
            .iter()
            .map(|(&v, &k)| (v, ChaveSimetrica::de_bytes(k)))
            .collect();
        let payload = abrir_e_validar_catalogo_sync(
            &selado,
            &par_pub,
            |v| k_cat_map.get(&v),
            &estado,
            &identidade.dono_id,
            &identidade.raiz_pub,
            &identidade.r_pub,
        )?;

        // ALTO 1.3: registra o suporte a sync de chat ANTES de qualquer retorno antecipado
        // (inclusive `rebase_disjunto_vencedor_local`). Pares v0.5.3 chegam com `false`.
        let remetente_eh_par_ativo = estado.dispositivos.get(&par_pub).is_some_and(|r| {
            r.papel == PapelDispositivo::Par && r.status == EstadoDispositivo::Ativo
        });
        self.registrar_suporte_sync_chat(
            par_pub,
            payload.suporta_sync_chat
                && remetente_eh_par_ativo
                && !self.ignorar_suporte_sync_chat_teste,
        );

        // Guard RAII (M6): garante invalidação do cache de segurança na saída da função mesmo em
        // retornos antecipados (`rebase_disjunto_vencedor_local`) ou erros `?` após tocar anel/catálogo.
        struct GuardInvalidarCache<'a>(&'a RedeGerente);
        impl Drop for GuardInvalidarCache<'_> {
            fn drop(&mut self) {
                self.0.invalidar_cache_seguranca_carga();
            }
        }
        let _guard_invalidar_cache = GuardInvalidarCache(self);

        // Menor #6: valida hashes dos envelopes contra o log em memória e grava o anel no chaveiro
        // ANTES de comitar o catálogo no SQLite (com rollback do chaveiro se o catálogo falhar).
        let anel_pre_atualizado = preparar_chaves_payload_catalogo_sync(&cat, &mut anel, &payload)?;
        if anel_pre_atualizado {
            self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
            self.invalidar_cache_seguranca_carga();
        }

        let papel_remetente = estado
            .dispositivos
            .get(&par_pub)
            .map(|r| r.papel)
            .unwrap_or(PapelDispositivo::Companion);
        let mut res = match aplicar_payload_catalogo_sync(
            &mut cat,
            &mut anel,
            &payload,
            papel_remetente,
            agora_unix_secs(),
        ) {
            Ok(r) => r,
            Err(e) => {
                if anel_pre_atualizado {
                    let _ = self.chaveiro.guardar_anel(&identidade.dono_id, &anel_anterior);
                    self.invalidar_cache_seguranca_carga();
                }
                return Err(e);
            }
        };
        if anel_pre_atualizado {
            res.anel_atualizado = true;
        }

        // Encerra os streams assim que o novo log vale localmente, antes do push ao celular.
        if res.log_avancou || res.envelopes_abertos > 0 {
            for (pk, _) in self.conexoes_urgentes_companions() {
                let visiveis = self.workspaces_visiveis_companion_sync(pk).unwrap_or_default();
                self.cancelar_recursos_companion_se(&pk, |wid| !visiveis.iter().any(|id| id == wid));
            }
        }

        // Aprende os endereços de escuta anunciados pelo próprio `Par` ativo remetente
        // (validados contra IPs públicos/próprios, deduplicados com teto de 8 e persistidos se mudaram).
        if !res.dispositivos_derrubar.contains(&par_pub)
            && let Ok(estado_pos) = cat.reconstruir_estado_atual()
            && let Some(reg_rem) = estado_pos.dispositivos.get(&par_pub)
            && reg_rem.papel == PapelDispositivo::Par
            && reg_rem.status == EstadoDispositivo::Ativo
            && !estado_pos.revogados.contains(&par_pub)
        {
            if !payload.meus_enderecos.is_empty() {
                self.aprender_enderecos_par(
                    &reg_rem.device_id,
                    &par_pub,
                    &payload.meus_enderecos,
                    Some(&mut cat),
                );
            }
            let ativas_sanitizadas: Vec<String> = payload
                .meus_workspaces_ativos
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(1024)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let mudou_presenca = {
                let mut mapa = self
                    .workspaces_por_par
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let prev = mapa.insert(par_pub, ativas_sanitizadas.clone());
                prev.as_ref() != Some(&ativas_sanitizadas)
            };
            if mudou_presenca {
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "estado_mudou",
                }));
            }
        }

        // A1: Se vencemos um `RebaseDisjunto`, reenviamos nossa cadeia vencedora ao par para que
        // ele faça o rebase e devolva a cadeia convergida.
        if res.rebase_disjunto_vencedor_local {
            return Ok(EfeitoCatalogoSync {
                res,
                nova_k_rede: None,
                precisa_push_catalogo_volta: true,
                precisa_broadcast_catalogo: false,
            });
        }

        // A1: Se perdemos o desempate num `RebaseDisjunto`, reassinamos nossos `Rotacionar`
        // disjuntos no topo da cadeia vencedora (rotacionando com nova chave CSPRNG se houve
        // revogação no ramo vencedor ou envelope emitido para dispositivo hoje revogado)
        // e enviamos de volta ao par!
        let mut precisa_push_catalogo_volta = false;
        let mut precisa_broadcast_catalogo = false;
        let mut anel_ja_persistido = anel_pre_atualizado;
        if !res.eventos_reaplicar_locais.is_empty() {
            let proprio_pub = anel.device_ed25519_pub();
            let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
            for ev_loc in &res.eventos_reaplicar_locais {
                if ev_loc.ator_pub != proprio_pub {
                    continue;
                }
                let payload_rot: PayloadRotacionar =
                    serde_json::from_str(&ev_loc.payload_json).map_err(|e| {
                        ErroRede::FormatoInvalido(format!(
                            "payload Rotacionar inválido ao fazer rebase local: {e}"
                        ))
                    })?;
                let estado_atual = cat.reconstruir_estado_atual()?;
                if !estado_atual.eh_admin_ativo(&proprio_pub) {
                    continue;
                }
                let sobreviventes: Vec<RegistroDispositivo> = estado_atual
                    .dispositivos
                    .values()
                    .filter(|r| r.status == EstadoDispositivo::Ativo)
                    .cloned()
                    .collect();
                let autorizadas_por_companion: HashMap<[u8; 32], BTreeSet<String>> = {
                    let mut mapa = HashMap::new();
                    for r in &sobreviventes {
                        if r.papel == PapelDispositivo::Companion {
                            let aut: BTreeSet<String> =
                                workspaces_autorizados_para_par(&cat, &estado_atual, r)?
                                    .into_iter()
                                    .collect();
                            mapa.insert(r.device_pub, aut);
                        }
                    }
                    mapa
                };
                let x25519_revogados: BTreeSet<[u8; 32]> = estado_atual
                    .dispositivos
                    .values()
                    .filter(|r| {
                        r.status == EstadoDispositivo::Revogado
                            || estado_atual.revogados.contains(&r.device_pub)
                    })
                    .map(|r| r.x25519_pub)
                    .collect();

                let anel_antes_rebase = anel.clone();
                let mut anel_rebase_mudou = false;
                let mut novas_versoes_rebase: BTreeMap<String, u32> = BTreeMap::new();
                let mut workspaces_atualizados: Vec<WorkspaceCatalogo> = cat.listar_workspaces()?;
                let mut workspaces_mudaram = false;
                let agora_iso = crate::db::agora();

                let mut envelopes_novos: Vec<EnvelopeChave> = Vec::new();
                for (escopo, &versao) in &payload_rot.nova_chave_versao {
                    // CRÍTICO 1.1: criação inicial concorrente de `K_canal_v1` — o ramo vencedor
                    // já tem `v1` deste canal; descartamos a nossa e adotamos a vencedora (nunca
                    // reemitimos `v1` por cima). Versões `> 1` nunca chegam aqui: o
                    // `mesclar_cadeias` só aceita rebase com interseção de `canal:*` em `v = 1`.
                    if escopo.starts_with(PREFIXO_ESCOPO_CANAL)
                        && versao == 1
                        && estado_atual.chave_versao_vigente.contains_key(escopo)
                    {
                        if adotar_k_canal_v1_vencedora(&cat, &mut anel, &estado_atual, escopo)? {
                            anel_rebase_mudou = true;
                        }
                        continue;
                    }
                    let revogado_teve_envelope = !x25519_revogados.is_empty()
                        && cat
                            .listar_envelopes(None, Some(escopo), Some(versao))
                            .unwrap_or_default()
                            .iter()
                            .any(|env| x25519_revogados.contains(&env.destinatario_pub));
                    let rotacionar_nova_chave =
                        !res.revogados_no_ramo_vencedor.is_empty() || revogado_teve_envelope;

                    // M1: Consulta a versão vigente no ramo vencedor (`estado_atual` + `anel`)
                    // para jamais sobrescrever versão já existente ao rotacionar pós-revogação!
                    let versao_vigente_no_vencedor = {
                        let v_est = estado_atual
                            .chave_versao_vigente
                            .get(escopo)
                            .copied()
                            .unwrap_or(0);
                        let v_anel = if let Some(bid) = escopo.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE) {
                            anel.k_workspace
                                .get(bid)
                                .and_then(|m| m.keys().next_back().copied())
                                .unwrap_or(0)
                        } else if let Some(bid) = escopo.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_COFRE_WIRE) {
                            anel.k_cofre_sync
                                .get(bid)
                                .and_then(|m| m.keys().next_back().copied())
                                .unwrap_or(0)
                        } else if let Some(cid) = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL) {
                            anel.k_canal
                                .get(cid)
                                .and_then(|m| m.keys().next_back().copied())
                                .unwrap_or(0)
                        } else if escopo == "rede" {
                            anel.k_rede.keys().next_back().copied().unwrap_or(0)
                        } else if escopo == "catalogo_dono" {
                            anel.k_catalogo.keys().next_back().copied().unwrap_or(0)
                        } else {
                            0
                        };
                        v_est.max(v_anel)
                    };

                    let versao_final = if rotacionar_nova_chave {
                        versao
                            .max(versao_vigente_no_vencedor)
                            .checked_add(1)
                            .ok_or_else(|| {
                                ErroRede::FormatoInvalido(format!(
                                    "estouro de chave_versao no rebase pós-revogação para '{escopo}'"
                                ))
                            })?
                    } else {
                        versao
                    };

                    if let Some(bid) = escopo.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE) {
                        let chave_bytes = if rotacionar_nova_chave {
                            let nova_k = ChaveSimetrica::gerar_aleatoria()?;
                            let bytes = *nova_k.as_bytes();
                            anel.k_workspace
                                .entry(bid.to_string())
                                .or_default()
                                .insert(versao_final, bytes);
                            anel_rebase_mudou = true;
                            if let Some(bc) = workspaces_atualizados
                                .iter_mut()
                                .find(|b| b.workspace_id == bid)
                            {
                                bc.chave_versao_vigente = versao_final;
                                bc.atualizado_em = agora_iso.clone();
                                workspaces_mudaram = true;
                            }
                            Some(bytes)
                        } else {
                            anel.k_workspace.get(bid).and_then(|m| m.get(&versao)).copied()
                        };
                        if let Some(k) = chave_bytes {
                            novas_versoes_rebase.insert(escopo.clone(), versao_final);
                            // A4: Inclui `Par`es ativos, `R_pub` E `Companion`s ativos autorizados para `bid`!
                            selar_para_destinatarios(
                                &mut envelopes_novos,
                                escopo,
                                versao_final,
                                TipoChave::Workspace,
                                &k,
                                &identidade.r_pub,
                                &sobreviventes,
                                |r| match r.papel {
                                    PapelDispositivo::Par => true,
                                    PapelDispositivo::Companion => autorizadas_por_companion
                                        .get(&r.device_pub)
                                        .is_some_and(|s| s.contains(bid)),
                                    PapelDispositivo::Librarian => false,
                                },
                            )?;
                        }
                    } else if let Some(bid) = escopo.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_COFRE_WIRE) {
                        let chave_bytes = if rotacionar_nova_chave {
                            let nova_k = ChaveSimetrica::gerar_aleatoria()?;
                            let bytes = *nova_k.as_bytes();
                            anel.k_cofre_sync
                                .entry(bid.to_string())
                                .or_default()
                                .insert(versao_final, bytes);
                            anel_rebase_mudou = true;
                            if let Some(bc) = workspaces_atualizados
                                .iter_mut()
                                .find(|b| b.workspace_id == bid)
                            {
                                bc.chave_versao_cofre = versao_final;
                                bc.atualizado_em = agora_iso.clone();
                                workspaces_mudaram = true;
                            }
                            Some(bytes)
                        } else {
                            anel.k_cofre_sync
                                .get(bid)
                                .and_then(|m| m.get(&versao))
                                .copied()
                        };
                        if let Some(k) = chave_bytes {
                            novas_versoes_rebase.insert(escopo.clone(), versao_final);
                            selar_para_destinatarios(
                                &mut envelopes_novos,
                                escopo,
                                versao_final,
                                TipoChave::CofreSync,
                                &k,
                                &identidade.r_pub,
                                &sobreviventes,
                                |r| r.papel == PapelDispositivo::Par,
                            )?;
                        }
                    } else if let Some(cid) = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL) {
                        let chave_bytes = if rotacionar_nova_chave {
                            let nova_k = ChaveSimetrica::gerar_aleatoria()?;
                            let bytes = *nova_k.as_bytes();
                            anel.k_canal
                                .entry(cid.to_string())
                                .or_default()
                                .insert(versao_final, bytes);
                            anel_rebase_mudou = true;
                            Some(bytes)
                        } else {
                            anel.k_canal.get(cid).and_then(|m| m.get(&versao)).copied()
                        };
                        if let Some(k) = chave_bytes {
                            novas_versoes_rebase.insert(escopo.clone(), versao_final);
                            selar_para_destinatarios(
                                &mut envelopes_novos,
                                escopo,
                                versao_final,
                                TipoChave::Canal,
                                &k,
                                &identidade.r_pub,
                                &sobreviventes,
                                |r| r.papel == PapelDispositivo::Par,
                            )?;
                        }
                    } else if escopo == "rede" {
                        let chave_bytes = if rotacionar_nova_chave {
                            let nova_k = ChaveSimetrica::gerar_aleatoria()?;
                            let bytes = *nova_k.as_bytes();
                            anel.k_rede.insert(versao_final, bytes);
                            anel_rebase_mudou = true;
                            Some(bytes)
                        } else {
                            anel.k_rede.get(&versao).copied()
                        };
                        if let Some(k) = chave_bytes {
                            novas_versoes_rebase.insert(escopo.clone(), versao_final);
                            selar_para_destinatarios(
                                &mut envelopes_novos,
                                escopo,
                                versao_final,
                                TipoChave::Rede,
                                &k,
                                &identidade.r_pub,
                                &sobreviventes,
                                |_| true,
                            )?;
                        }
                    } else if escopo == "catalogo_dono" {
                        let chave_bytes = if rotacionar_nova_chave {
                            let nova_k = ChaveSimetrica::gerar_aleatoria()?;
                            let bytes = *nova_k.as_bytes();
                            anel.k_catalogo.insert(versao_final, bytes);
                            anel_rebase_mudou = true;
                            Some(bytes)
                        } else {
                            anel.k_catalogo.get(&versao).copied()
                        };
                        if let Some(k) = chave_bytes {
                            novas_versoes_rebase.insert(escopo.clone(), versao_final);
                            selar_para_destinatarios(
                                &mut envelopes_novos,
                                escopo,
                                versao_final,
                                TipoChave::Catalogo,
                                &k,
                                &identidade.r_pub,
                                &sobreviventes,
                                |r| {
                                    matches!(
                                        r.papel,
                                        PapelDispositivo::Par | PapelDispositivo::Companion
                                    )
                                },
                            )?;
                        }
                    } else {
                        novas_versoes_rebase.insert(escopo.clone(), versao);
                    }
                }

                // A1: Persiste o anel com a nova chave CSPRNG no chaveiro ANTES de anexar ao catálogo!
                if anel_rebase_mudou {
                    self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
                    self.invalidar_cache_seguranca_carga();
                    res.anel_atualizado = true;
                    anel_ja_persistido = true;
                }

                // Nada a reassinar (ex.: o evento só criava `K_canal_v1` já adotada do vencedor).
                if novas_versoes_rebase.is_empty() {
                    continue;
                }

                let novo_payload = PayloadRotacionar {
                    motivo: payload_rot.motivo,
                    nova_chave_versao: novas_versoes_rebase,
                    envelopes_hashes: envelopes_novos.iter().map(|e| e.hash_blake3).collect(),
                    envelopes_removidos: Vec::new(),
                    substituir_envelopes: false,
                };
                let ev_reassinado = EventoLogDispositivos::criar_rotacionar(
                    estado_atual.cabeca_log.seq + 1,
                    estado_atual.cabeca_log.hash,
                    &novo_payload,
                    &ev_loc.criado_em,
                    &sk,
                )?;
                let workspaces_salvar: &[WorkspaceCatalogo] = if workspaces_mudaram {
                    &workspaces_atualizados
                } else {
                    &[]
                };
                match cat.anexar_evento_com_envelopes_e_workspaces(
                    &ev_reassinado,
                    &envelopes_novos,
                    workspaces_salvar,
                    agora_unix_secs(),
                ) {
                    Ok(estado_reassinado) => {
                        let _ = cat
                            .sincronizar_canais_com_estado(&estado_reassinado, agora_unix_secs());
                    }
                    Err(e) => {
                        if anel_rebase_mudou {
                            let _ =
                                self.chaveiro.guardar_anel(&identidade.dono_id, &anel_antes_rebase);
                            self.invalidar_cache_seguranca_carga();
                        }
                        return Err(e);
                    }
                }
                precisa_push_catalogo_volta = true;
                precisa_broadcast_catalogo = true;
            }
        }

        let nova_k_rede = if res.anel_atualizado {
            if !anel_ja_persistido {
                self.chaveiro.guardar_anel(&identidade.dono_id, &anel)?;
                self.invalidar_cache_seguranca_carga();
            }
            anel.k_rede_vigente()
                .map(|(_, k)| ChaveSimetrica::de_bytes(*k))
        } else {
            None
        };
        self.invalidar_cache_seguranca_carga();

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let workspaces_cat = cat.obter_ou_listar_workspaces_sync()?;
        let ativa_antes_conc = self.ativa_atual();
        let conc = {
            let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
            let mesmo_arc = Arc::ptr_eq(&self.cfg, &cfg_arc);
            let (res_conc, bancs_pos) = {
                let mut cfg_guard = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                let r = conciliar_workspaces_com_config(
                    &self.pasta_atelier,
                    &mut cfg_guard,
                    &cat,
                    &workspaces_cat,
                    &dev,
                )?;
                if r.config_mudou && caminho_cfg != self.pasta_atelier.join("config.toml") {
                    let _ = workspace::salvar_em(&caminho_cfg, &cfg_guard);
                }
                let bs = cfg_guard.workspaces.clone();
                (r, bs)
            };
            if !mesmo_arc && res_conc.config_mudou {
                let mut cfg_est = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
                cfg_est.workspaces = bancs_pos;
                let _ = workspace::salvar_em(&caminho_cfg, &cfg_est);
            }
            res_conc
        };
        if !conc.workspaces_criados.is_empty() || !conc.workspaces_renomeados.is_empty() {
            if !conc.workspaces_criados.is_empty() {
                self.sincronizar_workspaces_watcher();
                // Selective Sync: anuncia imediatamente aos pares o novo `minhas_bancadas_ativas`
                // agora incluindo a(s) bancada(s) recém-criadas localmente.
                precisa_push_catalogo_volta = true;
                precisa_broadcast_catalogo = true;
            }
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "bancadas_mudaram",
                "criadas": conc.workspaces_criados.len(),
                "renomeadas": conc.workspaces_renomeados.len(),
            }));
            if Self::ativa_mudou(&ativa_antes_conc, &self.ativa_atual()) {
                self.emitir_tela(json!({ "acao": "workspace_ativo" }));
            }
        }
        if !conc.conflitos_detectados.is_empty() {
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "conflito_bancada",
                "quantidade": conc.conflitos_detectados.len(),
            }));
        }

        // Preferências globais vencedoras (allowlist anti-RCE): valida cada campo antes de tocar
        // no `Config`, aplica sob `write()` lock em `Estado.cfg`, salva atomicamente via
        // `bancada::salvar_em`, solta o lock, reavalia orquestrador fora do lock e emite WS.
        if !res.preferencias_atualizadas.is_empty() {
            let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
            let (aplicadas, orq_mudou, prefs_finais, workspaces_caminhos) = {
                let mut cfg_guard = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
                let (aplicadas, orq_mudou) = aplicar_preferencias_globais_validadas(
                    &mut cfg_guard.preferencias,
                    &res.preferencias_atualizadas,
                    &self.pasta_atelier,
                );
                if aplicadas > 0 {
                    if let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg_guard) {
                        eprintln!(
                            "atelier: falha salvando preferências globais sincronizadas: {e}"
                        );
                    }
                    let prefs_clone = cfg_guard.preferencias.clone();
                    let cams: Vec<String> = cfg_guard
                        .workspaces
                        .iter()
                        .map(|b| b.caminho.clone())
                        .collect();
                    (aplicadas, orq_mudou, Some(prefs_clone), cams)
                } else {
                    (0, false, None, Vec::new())
                }
            };
            if orq_mudou {
                crate::conversa::orquestra::reavaliar(&workspaces_caminhos);
            }
            if aplicadas > 0
                && let Some(prefs_ws) = prefs_finais
            {
                self.emitir_tela(json!({
                    "acao": "preferencias",
                    "preferencias": prefs_ws,
                }));
            }
        }

        // K_canal após o catálogo convergir: (1) reparo de canais cujos envelopes uma revogação
        // de par v0.5.3 zerou; (2) semeadura de `geral`/`diretorio` ainda ausentes (upgrade).
        if !res.fork_detectado {
            drop(cat);
            match self.reparar_canais_sem_envelope(false) {
                Ok(true) => {
                    precisa_push_catalogo_volta = true;
                    precisa_broadcast_catalogo = true;
                }
                Ok(false) => {}
                Err(e) => eprintln!("[atelier-rede] aviso: falha reparando K_canal: {e}"),
            }
            match self.semear_canais_padrao(false, false) {
                Ok(true) => {
                    precisa_push_catalogo_volta = true;
                    precisa_broadcast_catalogo = true;
                }
                Ok(false) => {}
                Err(e) => eprintln!("[atelier-rede] aviso: falha semeando K_canal: {e}"),
            }
        }

        Ok(EfeitoCatalogoSync {
            res,
            nova_k_rede,
            precisa_push_catalogo_volta,
            precisa_broadcast_catalogo,
        })
    }

    fn montar_watermarks_pedidos_para_par_sync(
        &self,
        par_pub: [u8; 32],
        filtro_workspace: Option<&str>,
    ) -> ResRede<Vec<MensagemP1>> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(Vec::new());
        }
        let cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(Vec::new());
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(Vec::new());
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        if estado
            .dispositivos
            .get(&proprio_pub)
            .is_some_and(|r| r.papel == PapelDispositivo::Librarian)
        {
            return Ok(Vec::new());
        }
        let Some(reg_par) = estado.dispositivos.get(&par_pub) else {
            return Ok(Vec::new());
        };
        // Companion v0.6.0: nunca sincroniza bancadas inteiras por P1 (só RPCs explícitos e P0 restrito).
        if reg_par.status != EstadoDispositivo::Ativo
            || matches!(
                reg_par.papel,
                PapelDispositivo::Librarian | PapelDispositivo::Companion
            )
        {
            return Ok(Vec::new());
        }

        let autorizadas: BTreeSet<String> = workspaces_autorizados_para_par(&cat, &estado, reg_par)?
            .into_iter()
            .collect();
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };

        let mut pedidos = Vec::new();
        for b in &workspaces_cfg {
            let Some(bid) = ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            if !self.workspace_habilitado_localmente(&bid) {
                continue;
            }
            if !autorizadas.contains(&bid) || !anel.k_workspace.contains_key(&bid) {
                continue;
            }
            if let Some(f) = filtro_workspace
                && f != bid
                && !workspace::mesmo_caminho(&b.caminho, f)
            {
                continue;
            }
            let arq = workspace::banco_da(&b.caminho);
            if !arq.exists() {
                continue;
            }
            let Ok(conn) = crate::db::abrir_conexao_sync(&arq, &dev) else {
                continue;
            };
            garantir_semente_p1_sync(&conn, &dev, &b.caminho);
            registrar_dono_local_no_workspace(&conn, &identidade.dono_id);
            let Ok(wm) = ler_estado_watermark(&conn, &reg_par.device_id) else {
                continue;
            };
            pedidos.push(MensagemP1::WatermarksPedido {
                workspace_id: wm.workspace_id,
                meu_max_seq_local: wm.meu_max_seq_local,
                meu_ultimo_hlc: wm.meu_ultimo_hlc,
                poda_epoca: wm.poda_epoca,
                poda_cutoff_hlc: wm.poda_cutoff_hlc,
                encarnacao_id: wm.encarnacao_id,
            });
        }
        Ok(pedidos)
    }

    fn tratar_watermarks_pedido_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        meu_ultimo_hlc_rem: &str,
        poda_epoca_rem: i64,
        poda_cutoff_rem: &str,
        encarnacao_id_rem: &str,
    ) -> ResRede<Option<RespostaWatermarksPedido>> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let estado = cat.reconstruir_estado_atual()?;
        let reg_par = exigir_par_autorizado_workspace(&cat, &estado, &par_pub, workspace_id)?;

        let resposta_ausente = || {
            Ok(Some(RespostaWatermarksPedido {
                resposta: MensagemP1::WatermarksResposta {
                    workspace_id: workspace_id.to_string(),
                    seq_alvo_congelado: 0,
                    ultimo_seq_que_tenho_de_ti: 0,
                    poda_epoca: 0,
                    poda_cutoff_hlc: String::new(),
                    precisa_rebase: false,
                    workspace_ausente: true,
                    encarnacao_id: String::new(),
                },
                pedido_reverso: None,
            }))
        };

        // Selective Sync por máquina: se a bancada está desabilitada ou oculta nesta máquina,
        // responde `bancada_ausente = true` sem abrir banco nem baixar nada!
        if !self.workspace_habilitado_localmente(workspace_id) {
            return resposta_ausente();
        }

        // A2: Quando este nó online não possui a chave ou a pasta local da bancada
        // (ex.: conflito de nome pendente ou bancada removida), responde explicitamente
        // `bancada_ausente = true` em vez de silêncio `Ok(None)`.
        if anel
            .k_workspace
            .get(workspace_id)
            .and_then(|m| m.iter().next_back())
            .is_none()
        {
            return resposta_ausente();
        }
        let Some(caminho_banc) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            return resposta_ausente();
        };
        let arq_banc = workspace::banco_da(&caminho_banc);
        if !arq_banc.exists() {
            return resposta_ausente();
        }
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&arq_banc, &dev)?;
        garantir_semente_p1_sync(&conn, &dev, &caminho_banc);
        registrar_dono_local_no_workspace(&conn, &identidade.dono_id);

        // M6: Se o par recriou o atelier.db com novo `encarnacao_id`, zera watermarks, fronteira e em-voo!
        let resetou_enc =
            verificar_e_atualizar_encarnacao_peer(&conn, &reg_par.device_id, encarnacao_id_rem)?;
        {
            let mut r = self.fronteira_p1.lock().unwrap_or_else(|e| e.into_inner());
            r.limpar_workspace_ausente(workspace_id, &par_pub);
            if resetou_enc {
                r.remover(workspace_id, &par_pub);
            }
        }
        if resetou_enc {
            self.limpar_em_voo(&par_pub, workspace_id);
        }

        let wm = ler_estado_watermark(&conn, &reg_par.device_id)?;
        let seq_alvo_congelado = max_seq_para_peer(&conn, &reg_par.device_id)?;
        let ultimo_seq_que_tenho_de_ti = ler_ultimo_seq_recebido(&conn, &reg_par.device_id)?;

        // Menor #10: `precisa_rebase` na resposta indica se o DESTINATÁRIO (quem enviou o pedido)
        // precisa de rebase frente à nossa poda local (`poda_epoca_local > poda_epoca_remota &&
        // ultimo_hlc_remoto < poda_cutoff_local`).
        let precisa_rebase = RastreadorFronteiraP1::precisa_rebase(
            wm.poda_epoca,
            &wm.poda_cutoff_hlc,
            poda_epoca_rem,
            meu_ultimo_hlc_rem,
        );
        let _local_precisa_rebase = RastreadorFronteiraP1::precisa_rebase(
            poda_epoca_rem,
            poda_cutoff_rem,
            wm.poda_epoca,
            &wm.ultimo_hlc_recebido,
        );

        let tem_fronteira = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fronteira(workspace_id, &par_pub)
            .is_some();

        let resposta = MensagemP1::WatermarksResposta {
            workspace_id: workspace_id.to_string(),
            seq_alvo_congelado,
            ultimo_seq_que_tenho_de_ti,
            poda_epoca: wm.poda_epoca,
            poda_cutoff_hlc: wm.poda_cutoff_hlc.clone(),
            precisa_rebase,
            workspace_ausente: false,
            encarnacao_id: wm.encarnacao_id.clone(),
        };

        // M3: Nunca despeja `SyncOpsLote` diretamente em resposta a `WatermarksPedido`
        // (evita envio em dobro). Se ainda não temos um pedido em aberto e precisamos
        // fechar a direção reversa (sem fronteira ou há ops pendentes sem lote em voo),
        // enviamos um `WatermarksPedido` reverso para disparar o streaming sob demanda
        // exclusivamente em `tratar_watermarks_resposta_sync`.
        let chave_par = (par_pub, workspace_id.to_string());
        let tem_em_voo = self
            .ultimo_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&chave_par);
        let enviar_reverso = if !tem_fronteira
            || (seq_alvo_congelado > wm.ultimo_seq_enviado && !tem_em_voo)
        {
            self.watermarks_pedidos_em_aberto
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(chave_par)
        } else {
            false
        };

        let pedido_reverso = enviar_reverso.then(|| MensagemP1::WatermarksPedido {
            workspace_id: workspace_id.to_string(),
            meu_max_seq_local: wm.meu_max_seq_local,
            meu_ultimo_hlc: wm.meu_ultimo_hlc,
            poda_epoca: wm.poda_epoca,
            poda_cutoff_hlc: wm.poda_cutoff_hlc,
            encarnacao_id: wm.encarnacao_id,
        });

        Ok(Some(RespostaWatermarksPedido {
            resposta,
            pedido_reverso,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn tratar_watermarks_resposta_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        seq_alvo_congelado: i64,
        ultimo_seq_que_tenho_de_ti: i64,
        poda_epoca_rem: i64,
        poda_cutoff_rem: &str,
        precisa_rebase_rem: bool,
        workspace_ausente: bool,
        encarnacao_id_rem: &str,
    ) -> ResRede<EfeitoWatermarksResposta> {
        self.watermarks_pedidos_em_aberto
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(par_pub, workspace_id.to_string()));

        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(EfeitoWatermarksResposta::vazio());
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(EfeitoWatermarksResposta::vazio());
        };
        let estado = cat.reconstruir_estado_atual()?;
        let reg_par = exigir_par_autorizado_workspace(&cat, &estado, &par_pub, workspace_id)?;

        // A2: O par online respondeu explicitamente que não possui esta bancada localmente
        // (ex.: conflito pendente ou removida). Marca como ausente sem travar `p1_em_dia`.
        if workspace_ausente {
            self.fronteira_p1
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .marcar_workspace_ausente(workspace_id, par_pub);
            self.limpar_em_voo(&par_pub, workspace_id);
            return Ok(EfeitoWatermarksResposta {
                fronteira: None,
                proximo_lote: None,
                workspace_ausente: true,
                _precisa_rebase_local: false,
            });
        }

        // Selective Sync: ignora resposta de bancada desabilitada localmente sem erro.
        if !self.workspace_habilitado_localmente(workspace_id) {
            self.limpar_em_voo(&par_pub, workspace_id);
            return Ok(EfeitoWatermarksResposta::vazio());
        }

        let Some((v_vig, k_bytes)) = anel
            .k_workspace
            .get(workspace_id)
            .and_then(|m| m.iter().next_back())
            .map(|(&v, &k)| (v, k))
        else {
            return Ok(EfeitoWatermarksResposta::vazio());
        };
        let k_banc = ChaveSimetrica::de_bytes(k_bytes);

        let Some(caminho_banc) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            return Ok(EfeitoWatermarksResposta::vazio());
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho_banc), &dev)?;
        garantir_semente_p1_sync(&conn, &dev, &caminho_banc);
        registrar_dono_local_no_workspace(&conn, &identidade.dono_id);

        // M6: Se o par recriou o banco com novo `encarnacao_id`, zera watermarks, fronteira e em-voo!
        let resetou_enc =
            verificar_e_atualizar_encarnacao_peer(&conn, &reg_par.device_id, encarnacao_id_rem)?;
        if resetou_enc {
            self.fronteira_p1
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remover(workspace_id, &par_pub);
            self.limpar_em_voo(&par_pub, workspace_id);
        }

        let ja_recebido = ler_ultimo_seq_recebido(&conn, &reg_par.device_id)?;
        let wm = ler_estado_watermark(&conn, &reg_par.device_id)?;
        let precisa_rebase_local = precisa_rebase_rem
            || RastreadorFronteiraP1::precisa_rebase(
                poda_epoca_rem,
                poda_cutoff_rem,
                wm.poda_epoca,
                &wm.ultimo_hlc_recebido,
            );

        let fronteira = {
            let mut r = self.fronteira_p1.lock().unwrap_or_else(|e| e.into_inner());
            r.congelar_alvo(workspace_id, par_pub, seq_alvo_congelado, ja_recebido);
            r.atualizar_inbox(workspace_id, par_pub, wm.inbox_pendentes)
        };

        let desde_seq = if resetou_enc {
            0
        } else {
            if ultimo_seq_que_tenho_de_ti > wm.ultimo_seq_enviado {
                let _ = registrar_ack_enviado(
                    &conn,
                    &reg_par.device_id,
                    ultimo_seq_que_tenho_de_ti,
                    &crate::db::agora(),
                );
            }
            ultimo_seq_que_tenho_de_ti.max(0)
        };

        // M3: Streaming sob demanda — lê e envia NO MÁXIMO 1 lote; o restante avança via `SyncAck`.
        let escopo_banc = crate::contratos_v1::escopo_workspace(&workspace_id);
        let proximo_lote = if let Some(reserva) = ReservaEmVoo::tentar_reservar(
            &self.ultimo_seq_em_voo,
            par_pub,
            workspace_id,
            desde_seq,
        ) {
            let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
            let lote_opt = ler_lote_para_peer(
                &conn,
                workspace_id,
                &reg_par.device_id,
                desde_seq,
                &k_banc,
                v_vig,
                &dev.device_id,
                &identidade.dono_id,
                &sk,
                |dev_id| {
                    let (autor_pub, v_relay) =
                        resolver_autor_para_relay(&estado, dev_id, &escopo_banc, v_vig)?;
                    let kb = anel.k_workspace_versao(workspace_id, v_relay)?;
                    Some((autor_pub, v_relay, ChaveSimetrica::de_bytes(*kb)))
                },
            )?;
            if let Some(lote) = lote_opt {
                reserva.confirmar(lote.seq_fim);
                Some(lote)
            } else {
                None
            }
        } else {
            None
        };

        Ok(EfeitoWatermarksResposta {
            fronteira: Some(fronteira),
            proximo_lote,
            workspace_ausente: false,
            _precisa_rebase_local: precisa_rebase_local,
        })
    }

    fn coletar_lotes_push_para_par_sync(
        &self,
        par_pub: [u8; 32],
        filtro_workspace: Option<&str>,
    ) -> ResRede<Vec<SyncOpsLote>> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(Vec::new());
        }
        let cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(Vec::new());
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(Vec::new());
        };
        let estado = cat.reconstruir_estado_atual()?;
        let Some(reg_par) = estado.dispositivos.get(&par_pub) else {
            return Ok(Vec::new());
        };
        // Companion v0.6.0: nunca sincroniza bancadas inteiras por P1 (só RPCs explícitos e P0 restrito).
        if reg_par.status != EstadoDispositivo::Ativo
            || matches!(
                reg_par.papel,
                PapelDispositivo::Librarian | PapelDispositivo::Companion
            )
        {
            return Ok(Vec::new());
        }

        let autorizadas: BTreeSet<String> = workspaces_autorizados_para_par(&cat, &estado, reg_par)?
            .into_iter()
            .collect();
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };

        let rastreador_snap = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut lotes_unitarios = Vec::new();
        for b in &workspaces_cfg {
            let Some(bid) = ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            if !self.workspace_habilitado_localmente(&bid) {
                continue;
            }
            if rastreador_snap.workspace_ausente_no_par(&bid, &par_pub) {
                continue;
            }
            if !autorizadas.contains(&bid) {
                continue;
            }
            if let Some(f) = filtro_workspace
                && f != bid
                && !workspace::mesmo_caminho(&b.caminho, f)
            {
                continue;
            }
            let Some((v_vig, k_bytes)) = anel
                .k_workspace
                .get(&bid)
                .and_then(|m| m.iter().next_back())
                .map(|(&v, &k)| (v, k))
            else {
                continue;
            };
            let arq = workspace::banco_da(&b.caminho);
            if !arq.exists() {
                continue;
            }
            let Ok(conn) = crate::db::abrir_conexao_sync(&arq, &dev) else {
                continue;
            };
            garantir_semente_p1_sync(&conn, &dev, &b.caminho);
            registrar_dono_local_no_workspace(&conn, &identidade.dono_id);
            let Ok(wm) = ler_estado_watermark(&conn, &reg_par.device_id) else {
                continue;
            };
            // M3: No máximo 1 lote em voo por `(par_pub, bancada_id)`; lotes seguintes seguem via `SyncAck`.
            let Some(reserva) = ReservaEmVoo::tentar_reservar(
                &self.ultimo_seq_em_voo,
                par_pub,
                &bid,
                wm.ultimo_seq_enviado,
            ) else {
                continue;
            };
            let k_banc = ChaveSimetrica::de_bytes(k_bytes);
            let escopo_banc = crate::contratos_v1::escopo_workspace(&bid);
            if let Ok(Some(lote)) = ler_lote_para_peer(
                &conn,
                &bid,
                &reg_par.device_id,
                wm.ultimo_seq_enviado,
                &k_banc,
                v_vig,
                &dev.device_id,
                &identidade.dono_id,
                &sk,
                |dev_id| {
                    let (autor_pub, v_relay) =
                        resolver_autor_para_relay(&estado, dev_id, &escopo_banc, v_vig)?;
                    let kb = anel.k_workspace_versao(&bid, v_relay)?;
                    Some((autor_pub, v_relay, ChaveSimetrica::de_bytes(*kb)))
                },
            ) {
                reserva.confirmar(lote.seq_fim);
                lotes_unitarios.push(lote);
            }
        }
        Ok(lotes_unitarios)
    }

    fn tratar_sync_ops_lote_sync(
        &self,
        par_pub: [u8; 32],
        lote: SyncOpsLote,
    ) -> ResRede<Option<EfeitoLoteRemoto>> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede ausente ao receber SyncOpsLote".into())
        })?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| {
                ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
            })?;
        let estado = cat.reconstruir_estado_atual()?;
        let reg_par = exigir_par_autorizado_workspace(&cat, &estado, &par_pub, &lote.workspace_id)?;

        // Selective Sync: bancada desabilitada localmente -> ignora sem erro e sem baixar/aplicar.
        if !self.workspace_habilitado_localmente(&lote.workspace_id) {
            return Ok(None);
        }

        let k_versoes: BTreeMap<u32, ChaveSimetrica> = anel
            .k_workspace
            .get(&lote.workspace_id)
            .map(|m| {
                m.iter()
                    .map(|(&v, &k)| (v, ChaveSimetrica::de_bytes(k)))
                    .collect()
            })
            .unwrap_or_default();
        if k_versoes.is_empty() {
            return Err(ErroRede::Cripto(format!(
                "chave de bancada '{}' indisponível no anel local",
                lote.workspace_id
            )));
        }

        let caminho = self
            .localizar_caminho_workspace_por_id(&lote.workspace_id)
            .ok_or_else(|| {
                ErroRede::Invalido(format!(
                    "bancada '{}' não encontrada no config.toml local",
                    lote.workspace_id
                ))
            })?;
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho), &dev)?;

        let versao_dominio_antes = crate::db::dominio_versao(&conn);
        let res = aplicar_lote_remoto_com_supressao(
            &conn,
            Some(Path::new(&caminho)),
            &lote.workspace_id,
            &reg_par.device_id,
            &dev,
            &lote,
            |v| k_versoes.get(&v),
            &estado,
            &identidade.dono_id,
            agora_ms() as i64,
            Some(self.supressao_eco.as_ref()),
        )?;
        let versao_dominio_depois = crate::db::dominio_versao(&conn);

        // Pós-aplicação P1 de `sync_arquivos`: contabiliza conflitos de arquivo, prepara
        // staging FORA de `fila_carga.lock()` (M5) e só segura o lock para operações rápidas em RAM.
        if res.arquivos_conflito_salvos > 0 {
            self.fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .incrementar_conflitos_arquivo(res.arquivos_conflito_salvos as u64);
        }
        let mut enfileirou_carga = false;
        if !res.arquivos_removidos.is_empty() || !res.arquivos_remotos_novos.is_empty() {
            let nome_workspace = self
                .nome_workspace_por_id(&lote.workspace_id)
                .unwrap_or_else(|| lote.workspace_id.clone());

            // 1. Leitura SQLite e leitura/GC de staging (`meta.json`) FORA de `fila_carga.lock()` (M5).
            let mut preparados_p2 = Vec::new();
            for uuid_novo in &res.arquivos_remotos_novos {
                if let Ok(Some(arq)) = sync_arquivos::buscar_por_uuid(&conn, uuid_novo)
                    && arq.apagado_em.is_none()
                    && arq.estado_local != "local"
                    && arq.estado_local != sync_arquivos::ESTADO_QUARENTENA
                    && !sync_arquivos::eh_arquivo_aposentado_zip(&arq.caminho_relativo)
                    && let Ok(meta) =
                        carregar_ou_inicializar_staging(&self.pasta_atelier, &lote.workspace_id, &arq)
                {
                    preparados_p2.push((arq, meta));
                }
            }

            // 2. Mutações estritamente em RAM sob `fila_carga.lock()`.
            {
                let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
                for uuid_rem in &res.arquivos_removidos {
                    let _ = fila.remover_tarefa(&lote.workspace_id, uuid_rem);
                }
                for (arq, meta) in preparados_p2 {
                    if fila.enfileirar_com_meta(
                        &lote.workspace_id,
                        &nome_workspace,
                        &arq,
                        PrioridadeCarga::P2,
                        meta,
                    ) {
                        enfileirou_carga = true;
                    }
                }
                if enfileirou_carga {
                    fila.limpar_pares_sem_arquivo_workspace(&lote.workspace_id);
                }
            }

            // 3. Remoção de diretórios de staging (`remove_dir_all`) FORA de `fila_carga.lock()` (M5).
            for uuid_rem in &res.arquivos_removidos {
                // M2: limpa exclusivamente o staging deste `arquivo_uuid`, sem afetar outros
                // arquivos que compartilhem o mesmo `sha256_total`.
                limpar_staging_arquivo(&self.pasta_atelier, &lote.workspace_id, uuid_rem);
            }
        }
        if enfileirou_carga {
            self.carga_acordar.notify_one();
        }

        // Notifica atores vivos em `VIVAS` cujas conversas foram tocadas por este lote
        if !res.conversa_ids_afetados.is_empty() {
            crate::conversa::notificar_sync_aplicado(&caminho, &res.conversa_ids_afetados);
        }

        // Emite `mudou` e `conflito_salvo` imediatamente após o commit e ANTES de avançar
        // `fronteira_p1`, eliminando qualquer janela entre o dado gravado no SQLite e o broadcast.
        // Lotes exclusivamente de conversa/tarefa não alteram `dominio_versao` nem geram conflito
        // de domínio/arquivo, evitando recargas desnecessárias da UI durante sync de chat.
        if deve_emitir_mudou_lote_p1(versao_dominio_antes, versao_dominio_depois, &res) {
            self.emitir_tela(json!({
                "acao": "mudou",
                "bancada": chave_da_tela(&caminho),
            }));
        }
        // M9: Emite `caminho_backup` real para cada conflito de arquivo preservado pós-commit
        // (rename/tombstone vs. edição local em `.atelier-versoes/`).
        for (arquivo_uuid, caminho_rel, caminho_backup) in &res.backups_conflito_salvos {
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "conflito_salvo",
                "bancada_id": lote.workspace_id,
                "arquivo_uuid": arquivo_uuid,
                "caminho_relativo": caminho_rel,
                "caminho_backup": caminho_backup,
            }));
        }
        let conflitos_texto_lote = res
            .conflitos_salvos
            .saturating_sub(res.backups_conflito_salvos.len() as u32);
        if conflitos_texto_lote > 0 {
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "conflito_salvo",
                "bancada_id": lote.workspace_id,
                "conflitos_salvos": conflitos_texto_lote,
            }));
        }

        let fronteira = {
            let mut r = self.fronteira_p1.lock().unwrap_or_else(|e| e.into_inner());
            r.registrar_intervalo_aplicado(
                &lote.workspace_id,
                par_pub,
                lote.seq_inicio,
                res.ate_seq,
                &res.seqs_aplicados,
            );
            r.atualizar_inbox(&lote.workspace_id, par_pub, res.inbox_pendentes)
        };

        Ok(Some(EfeitoLoteRemoto {
            workspace_id: lote.workspace_id,
            res,
            fronteira,
        }))
    }

    fn tratar_sync_ack_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        ate_seq: i64,
    ) -> ResRede<Option<SyncOpsLote>> {
        if !self.workspace_habilitado_localmente(workspace_id) {
            self.limpar_em_voo(&par_pub, workspace_id);
            return Ok(None);
        }
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let estado = cat.reconstruir_estado_atual()?;
        let reg_par = exigir_par_autorizado_workspace(&cat, &estado, &par_pub, workspace_id)?;
        let Some(caminho) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            return Ok(None);
        };
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho), &dev)?;
        registrar_ack_enviado(&conn, &reg_par.device_id, ate_seq, &crate::db::agora())?;

        // M3: Libera o lote confirmado em voo (se `ate_seq >= em_voo`) e puxa sob demanda
        // **apenas o próximo lote** (memória O(1), sem materializar backlog inteiro).
        {
            let chave = (par_pub, workspace_id.to_string());
            let mut mapa = self
                .ultimo_seq_em_voo
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(&em_voo) = mapa.get(&chave)
                && em_voo >= 0
                && em_voo <= ate_seq
            {
                mapa.remove(&chave);
            }
        }

        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let Some((v_vig, k_bytes)) = anel
            .k_workspace
            .get(workspace_id)
            .and_then(|m| m.iter().next_back())
            .map(|(&v, &k)| (v, k))
        else {
            return Ok(None);
        };

        garantir_semente_p1_sync(&conn, &dev, &caminho);
        registrar_dono_local_no_workspace(&conn, &identidade.dono_id);
        let wm = ler_estado_watermark(&conn, &reg_par.device_id)?;
        let desde_seq = wm.ultimo_seq_enviado.max(ate_seq).max(0);
        let Some(reserva) =
            ReservaEmVoo::tentar_reservar(&self.ultimo_seq_em_voo, par_pub, workspace_id, desde_seq)
        else {
            return Ok(None);
        };

        let k_banc = ChaveSimetrica::de_bytes(k_bytes);
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let escopo_banc = crate::contratos_v1::escopo_workspace(&workspace_id);
        let prox = ler_lote_para_peer(
            &conn,
            workspace_id,
            &reg_par.device_id,
            desde_seq,
            &k_banc,
            v_vig,
            &dev.device_id,
            &identidade.dono_id,
            &sk,
            |dev_id| {
                let (autor_pub, v_relay) =
                    resolver_autor_para_relay(&estado, dev_id, &escopo_banc, v_vig)?;
                let kb = anel.k_workspace_versao(workspace_id, v_relay)?;
                Some((autor_pub, v_relay, ChaveSimetrica::de_bytes(*kb)))
            },
        )?;
        if let Some(lote) = prox {
            reserva.confirmar(lote.seq_fim);
            Ok(Some(lote))
        } else {
            Ok(None)
        }
    }

    // ---------- Motor de Sync do Cofre no `canal_urgente` (Fatia 6 Passo 4, §5.6) ----------

    fn montar_watermarks_cofre_pedidos_para_par_sync(
        &self,
        par_pub: [u8; 32],
        filtro_workspace: Option<&str>,
    ) -> ResRede<Vec<MensagemP1>> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(Vec::new());
        }
        let cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(Vec::new());
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(Vec::new());
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        if exigir_par_ativo_cofre(&cat, &estado, &proprio_pub, &par_pub).is_err() {
            return Ok(Vec::new());
        }

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };

        let rastreador_snap = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut pedidos = Vec::new();
        for b in &workspaces_cfg {
            let Some(bid) = ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            if !self.workspace_habilitado_localmente(&bid) {
                continue;
            }
            if rastreador_snap.workspace_ausente_no_par(&bid, &par_pub) {
                continue;
            }
            if anel.k_cofre_sync_vigente(&bid).is_none() {
                continue;
            }
            if let Some(f) = filtro_workspace
                && f != bid
                && !workspace::mesmo_caminho(&b.caminho, f)
            {
                continue;
            }
            let arq_cofre = Path::new(&b.caminho).join(crate::cofre::ARQUIVO);
            if arq_cofre.exists() {
                let Ok(conn) = crate::cofre::abrir_com_device(&b.caminho, &dev) else {
                    continue;
                };
                let _ = crate::cofre::semear_ops_cofre_iniciais_com_device(&conn, &dev);
                let Ok(meta) = crate::cofre::ler_meta_cofre(&conn) else {
                    continue;
                };
                let max_seq = crate::cofre::max_seq_cofre(&conn).unwrap_or(0);
                pedidos.push(MensagemP1::CofreWatermarksPedido {
                    workspace_id: bid,
                    meu_max_seq_local: max_seq,
                    meu_ultimo_hlc: meta.ultimo_hlc,
                    poda_epoca: meta.poda_epoca,
                    poda_cutoff_hlc: meta.poda_cutoff_hlc,
                    encarnacao_id: meta.encarnacao_id,
                });
            } else {
                // Bootstrap sem `cofre.db` prévio: anuncia estado vazio sem criar arquivo no disco.
                pedidos.push(MensagemP1::CofreWatermarksPedido {
                    workspace_id: bid,
                    meu_max_seq_local: 0,
                    meu_ultimo_hlc: String::new(),
                    poda_epoca: 0,
                    poda_cutoff_hlc: String::new(),
                    encarnacao_id: String::new(),
                });
            }
        }
        Ok(pedidos)
    }

    fn tratar_cofre_watermarks_pedido_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        meu_ultimo_hlc_rem: &str,
        poda_epoca_rem: i64,
        _poda_cutoff_rem: &str,
        encarnacao_id_rem: &str,
    ) -> ResRede<Option<RespostaWatermarksPedido>> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        let reg_par = exigir_par_ativo_cofre(&cat, &estado, &proprio_pub, &par_pub)?;

        let resposta_ausente = || {
            Ok(Some(RespostaWatermarksPedido {
                resposta: MensagemP1::CofreWatermarksResposta {
                    workspace_id: workspace_id.to_string(),
                    seq_alvo_congelado: 0,
                    ultimo_seq_que_tenho_de_ti: 0,
                    poda_epoca: 0,
                    poda_cutoff_hlc: String::new(),
                    precisa_rebase: false,
                    cofre_ausente: true,
                    encarnacao_id: String::new(),
                },
                pedido_reverso: None,
            }))
        };

        // Selective Sync: bancada desabilitada localmente -> responde `cofre_ausente: true`
        // sem criar/abrir/enviar `cofre.db`.
        if !self.workspace_habilitado_localmente(workspace_id) {
            return resposta_ausente();
        }

        if anel.k_cofre_sync_vigente(workspace_id).is_none() {
            return resposta_ausente();
        }
        let Some(caminho_banc) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            return resposta_ausente();
        };
        let arq_cofre = Path::new(&caminho_banc).join(crate::cofre::ARQUIVO);
        if !arq_cofre.exists() {
            // Bootstrap sem `cofre.db` prévio: responde `cofre_ausente: true` sem criar arquivo vazio.
            return resposta_ausente();
        }

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::cofre::abrir_com_device(&caminho_banc, &dev)?;
        let _ = crate::cofre::semear_ops_cofre_iniciais_com_device(&conn, &dev);

        let resetou_enc = crate::cofre::verificar_e_atualizar_encarnacao_peer_cofre(
            &conn,
            &reg_par.device_id,
            encarnacao_id_rem,
        )?;
        if resetou_enc {
            self.limpar_cofre_em_voo(&par_pub, workspace_id);
        }

        let meta = crate::cofre::ler_meta_cofre(&conn)?;
        let wm = crate::cofre::ler_watermark_cofre(&conn, &reg_par.device_id)?;
        let ultimo_enviado = crate::cofre::ler_ultimo_seq_enviado_cofre(&conn, &reg_par.device_id)?;
        let seq_alvo_congelado = crate::cofre::max_seq_cofre_para_peer(&conn, &reg_par.device_id)?;
        let meu_max_seq_local = crate::cofre::max_seq_cofre(&conn)?;

        let precisa_rebase = RastreadorFronteiraP1::precisa_rebase(
            meta.poda_epoca,
            &meta.poda_cutoff_hlc,
            poda_epoca_rem,
            meu_ultimo_hlc_rem,
        );

        let resposta = MensagemP1::CofreWatermarksResposta {
            workspace_id: workspace_id.to_string(),
            seq_alvo_congelado,
            ultimo_seq_que_tenho_de_ti: wm.ultimo_seq_recebido,
            poda_epoca: meta.poda_epoca,
            poda_cutoff_hlc: meta.poda_cutoff_hlc.clone(),
            precisa_rebase,
            cofre_ausente: false,
            encarnacao_id: meta.encarnacao_id.clone(),
        };

        let chave_par = (par_pub, workspace_id.to_string());
        let tem_em_voo = self
            .cofre_seq_em_voo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&chave_par);
        let par_sem_cofre = encarnacao_id_rem.trim().is_empty();
        let precisa_enviar_para_par =
            seq_alvo_congelado > ultimo_enviado || (par_sem_cofre && seq_alvo_congelado > 0);
        let enviar_reverso = if precisa_enviar_para_par && !tem_em_voo {
            self.cofre_watermarks_pedidos_em_aberto
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(chave_par)
        } else {
            false
        };

        let pedido_reverso = enviar_reverso.then(|| MensagemP1::CofreWatermarksPedido {
            workspace_id: workspace_id.to_string(),
            meu_max_seq_local,
            meu_ultimo_hlc: meta.ultimo_hlc,
            poda_epoca: meta.poda_epoca,
            poda_cutoff_hlc: meta.poda_cutoff_hlc,
            encarnacao_id: meta.encarnacao_id,
        });

        Ok(Some(RespostaWatermarksPedido {
            resposta,
            pedido_reverso,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn tratar_cofre_watermarks_resposta_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        _seq_alvo_congelado: i64,
        ultimo_seq_que_tenho_de_ti: i64,
        _poda_epoca_rem: i64,
        _poda_cutoff_rem: &str,
        _precisa_rebase_rem: bool,
        cofre_ausente: bool,
        encarnacao_id_rem: &str,
    ) -> ResRede<Option<LoteCofre>> {
        self.cofre_watermarks_pedidos_em_aberto
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(par_pub, workspace_id.to_string()));

        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        let reg_par = exigir_par_ativo_cofre(&cat, &estado, &proprio_pub, &par_pub)?;

        // Selective Sync: bancada desabilitada localmente -> ignora sem erro.
        if !self.workspace_habilitado_localmente(workspace_id) {
            self.limpar_cofre_em_voo(&par_pub, workspace_id);
            return Ok(None);
        }

        if anel.k_cofre_sync_vigente(workspace_id).is_none() {
            return Ok(None);
        }
        let Some(caminho_banc) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            return Ok(None);
        };
        let arq_cofre = Path::new(&caminho_banc).join(crate::cofre::ARQUIVO);
        if !arq_cofre.exists() {
            return Ok(None);
        }

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::cofre::abrir_com_device(&caminho_banc, &dev)?;
        let _ = crate::cofre::semear_ops_cofre_iniciais_com_device(&conn, &dev);

        let desde_seq = if cofre_ausente {
            // Par ainda não possui `cofre.db`: bootstrap completo desde `seq 0`.
            self.limpar_cofre_em_voo(&par_pub, workspace_id);
            0
        } else {
            let resetou_enc = crate::cofre::verificar_e_atualizar_encarnacao_peer_cofre(
                &conn,
                &reg_par.device_id,
                encarnacao_id_rem,
            )?;
            if resetou_enc {
                self.limpar_cofre_em_voo(&par_pub, workspace_id);
                0
            } else {
                let ultimo_env =
                    crate::cofre::ler_ultimo_seq_enviado_cofre(&conn, &reg_par.device_id)?;
                if ultimo_seq_que_tenho_de_ti > ultimo_env {
                    let _ = crate::cofre::registrar_ultimo_seq_enviado_cofre(
                        &conn,
                        &reg_par.device_id,
                        ultimo_seq_que_tenho_de_ti,
                    );
                }
                ultimo_seq_que_tenho_de_ti.max(0)
            }
        };

        let Some(reserva) = ReservaEmVoo::tentar_reservar(
            &self.cofre_seq_em_voo,
            par_pub,
            workspace_id,
            desde_seq,
        ) else {
            return Ok(None);
        };

        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let lote_opt = ler_lote_cofre_para_peer(
            &conn,
            workspace_id,
            &par_pub,
            &reg_par.device_id,
            desde_seq,
            &anel,
            &estado,
            &dev.device_id,
            &identidade.dono_id,
            &sk,
        )?;
        if let Some(lote) = lote_opt {
            reserva.confirmar(lote.seq_fim);
            Ok(Some(lote))
        } else {
            Ok(None)
        }
    }

    fn coletar_lotes_push_cofre_para_par_sync(
        &self,
        par_pub: [u8; 32],
        filtro_workspace: Option<&str>,
    ) -> ResRede<Vec<LoteCofre>> {
        let caminho_cat = self.caminho_catalogo();
        if !caminho_cat.exists() {
            return Ok(Vec::new());
        }
        let cat = CatalogoDono::abrir(&caminho_cat)?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(Vec::new());
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(Vec::new());
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        let Ok(reg_par) = exigir_par_ativo_cofre(&cat, &estado, &proprio_pub, &par_pub) else {
            return Ok(Vec::new());
        };

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };

        let rastreador_snap = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut lotes = Vec::new();
        for b in &workspaces_cfg {
            let Some(bid) = ler_workspace_id_existente(&b.caminho) else {
                continue;
            };
            if !self.workspace_habilitado_localmente(&bid) {
                continue;
            }
            if rastreador_snap.workspace_ausente_no_par(&bid, &par_pub) {
                continue;
            }
            if anel.k_cofre_sync_vigente(&bid).is_none() {
                continue;
            }
            if let Some(f) = filtro_workspace
                && f != bid
                && !workspace::mesmo_caminho(&b.caminho, f)
            {
                continue;
            }
            let arq_cofre = Path::new(&b.caminho).join(crate::cofre::ARQUIVO);
            if !arq_cofre.exists() {
                continue;
            }
            let Ok(conn) = crate::cofre::abrir_com_device(&b.caminho, &dev) else {
                continue;
            };
            let _ = crate::cofre::semear_ops_cofre_iniciais_com_device(&conn, &dev);
            let ultimo_env = crate::cofre::ler_ultimo_seq_enviado_cofre(&conn, &reg_par.device_id)
                .unwrap_or(0);
            let Some(reserva) = ReservaEmVoo::tentar_reservar(
                &self.cofre_seq_em_voo,
                par_pub,
                &bid,
                ultimo_env,
            ) else {
                continue;
            };
            if let Ok(Some(lote)) = ler_lote_cofre_para_peer(
                &conn,
                &bid,
                &par_pub,
                &reg_par.device_id,
                ultimo_env,
                &anel,
                &estado,
                &dev.device_id,
                &identidade.dono_id,
                &sk,
            ) {
                reserva.confirmar(lote.seq_fim);
                lotes.push(lote);
            }
        }
        Ok(lotes)
    }

    fn tratar_cofre_ops_lote_sync(
        &self,
        par_pub: [u8; 32],
        lote: LoteCofre,
    ) -> ResRede<Option<EfeitoCofreLoteRemoto>> {
        validar_limites_lote_cofre(&lote)?;

        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let identidade = cat.obter_identidade()?.ok_or_else(|| {
            ErroRede::Invalido("identidade_rede ausente ao receber CofreOpsLote".into())
        })?;
        let anel = self
            .chaveiro
            .carregar_anel(&identidade.dono_id)?
            .ok_or_else(|| {
                ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into())
            })?;
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        let reg_par = exigir_par_ativo_cofre(&cat, &estado, &proprio_pub, &par_pub)?;

        // Selective Sync: bancada desabilitada localmente -> ignora sem erro e sem criar `cofre.db`.
        if !self.workspace_habilitado_localmente(&lote.workspace_id) {
            return Ok(None);
        }

        if anel
            .k_cofre_sync
            .get(&lote.workspace_id)
            .is_none_or(|m| m.is_empty())
        {
            return Err(ErroRede::Cripto(format!(
                "K_cofre_sync indisponível no anel local para a bancada '{}'",
                lote.workspace_id
            )));
        }

        let caminho = self
            .localizar_caminho_workspace_por_id(&lote.workspace_id)
            .ok_or_else(|| {
                ErroRede::Invalido(format!(
                    "bancada '{}' não encontrada no config.toml local",
                    lote.workspace_id
                ))
            })?;
        let arq_cofre = Path::new(&caminho).join(crate::cofre::ARQUIVO);
        let agora = agora_ms() as i64;

        // Bootstrap seguro sem criar `cofre.db` vazio:
        // - Lote vazio sem `cofre.db` prévio apenas confirma watermark sem tocar o disco;
        // - Lote não vazio pré-valida todas as ops com `K_cofre_sync_vN` ANTES de criar `cofre.db`
        //   (descartando apenas ops problemáticas de terceiros em relay sem derrubar o par).
        if !arq_cofre.exists() {
            if lote.ops.is_empty() {
                return Ok(Some(EfeitoCofreLoteRemoto {
                    workspace_id: lote.workspace_id,
                    ate_seq: lote.seq_fim.max(0),
                    ultimo_hlc: String::new(),
                    aplicadas: 0,
                }));
            }
            let (ops_validas, _) = validar_lote_cofre_em_memoria(
                &lote.workspace_id,
                &par_pub,
                &reg_par.device_id,
                &lote,
                &anel,
                &estado,
                &identidade.dono_id,
                agora,
            )?;
            if ops_validas.is_empty() {
                return Ok(Some(EfeitoCofreLoteRemoto {
                    workspace_id: lote.workspace_id,
                    ate_seq: lote.seq_fim.max(0),
                    ultimo_hlc: String::new(),
                    aplicadas: 0,
                }));
            }
        }

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::cofre::abrir_com_device(&caminho, &dev)?;
        let res = aplicar_lote_cofre_remoto(
            &conn,
            &lote.workspace_id,
            &par_pub,
            &reg_par.device_id,
            &dev,
            &lote,
            &anel,
            &estado,
            &identidade.dono_id,
            agora,
        )?;

        if res.aplicadas > 0 {
            self.emitir_tela(json!({
                "acao": "cofre-mudou",
                "bancada": chave_da_tela(&caminho),
            }));
        }

        Ok(Some(EfeitoCofreLoteRemoto {
            workspace_id: lote.workspace_id,
            ate_seq: res.ate_seq,
            ultimo_hlc: res.ultimo_hlc,
            aplicadas: res.aplicadas,
        }))
    }

    fn tratar_cofre_ack_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        ate_seq: i64,
    ) -> ResRede<Option<LoteCofre>> {
        if !self.workspace_habilitado_localmente(workspace_id) {
            self.limpar_cofre_em_voo(&par_pub, workspace_id);
            return Ok(None);
        }
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok(None);
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok(None);
        };
        let estado = cat.reconstruir_estado_atual()?;
        let proprio_pub = anel.device_ed25519_pub();
        let reg_par = exigir_par_ativo_cofre(&cat, &estado, &proprio_pub, &par_pub)?;

        let Some(caminho) = self.localizar_caminho_workspace_por_id(workspace_id) else {
            return Ok(None);
        };
        let arq_cofre = Path::new(&caminho).join(crate::cofre::ARQUIVO);
        if !arq_cofre.exists() {
            self.limpar_cofre_em_voo(&par_pub, workspace_id);
            return Ok(None);
        }

        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::cofre::abrir_com_device(&caminho, &dev)?;
        crate::cofre::registrar_ultimo_seq_enviado_cofre(&conn, &reg_par.device_id, ate_seq)?;

        // Libera o lote confirmado em voo e puxa sob demanda apenas o próximo lote (streaming O(1)).
        {
            let chave = (par_pub, workspace_id.to_string());
            let mut mapa = self
                .cofre_seq_em_voo
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(&em_voo) = mapa.get(&chave)
                && em_voo >= 0
                && em_voo <= ate_seq
            {
                mapa.remove(&chave);
            }
        }

        if anel.k_cofre_sync_vigente(workspace_id).is_none() {
            return Ok(None);
        }

        let ultimo_env = crate::cofre::ler_ultimo_seq_enviado_cofre(&conn, &reg_par.device_id)?;
        let desde_seq = ultimo_env.max(ate_seq).max(0);
        let Some(reserva) = ReservaEmVoo::tentar_reservar(
            &self.cofre_seq_em_voo,
            par_pub,
            workspace_id,
            desde_seq,
        ) else {
            return Ok(None);
        };

        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let prox = ler_lote_cofre_para_peer(
            &conn,
            workspace_id,
            &par_pub,
            &reg_par.device_id,
            desde_seq,
            &anel,
            &estado,
            &dev.device_id,
            &identidade.dono_id,
            &sk,
        )?;
        if let Some(lote) = prox {
            reserva.confirmar(lote.seq_fim);
            Ok(Some(lote))
        } else {
            Ok(None)
        }
    }

    // ---------- Protocolo RPC unificado anti-RCE (Fatia 4, §6.3) ----------

    pub(super) fn carregar_contexto_par_rpc_sync(
        &self,
        par_pub: &[u8; 32],
    ) -> ResRede<(RegistroDispositivo, Vec<String>, bool)> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let estado = cat.reconstruir_estado_atual()?;
        if estado.revogados.contains(par_pub) || cat.esta_suspenso(par_pub)? {
            return Err(ErroRede::DispositivoRevogado(
                "dispositivo revogado ou suspenso no log".into(),
            ));
        }
        let reg = estado
            .dispositivos
            .get(par_pub)
            .ok_or_else(|| {
                ErroRede::NaoAutorizado("dispositivo não consta no log de confiança".into())
            })?
            .clone();
        if reg.status != EstadoDispositivo::Ativo {
            return Err(ErroRede::NaoAutorizado(
                "dispositivo não está ativo no log de confiança".into(),
            ));
        }
        let workspaces_autorizados = workspaces_autorizados_para_par(&cat, &estado, &reg)?;
        let bloqueado = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .preferencias
            .rede
            .controle_remoto_bloqueado;
        Ok((reg, workspaces_autorizados, bloqueado))
    }

    fn drenar_lotes_p1_para_par_sync(
        &self,
        par_pub: [u8; 32],
        workspace_id: &str,
        caminho: &str,
    ) -> ResRede<(Vec<SyncOpsLote>, i64)> {
        let cat = CatalogoDono::abrir(&self.caminho_catalogo())?;
        let Some(identidade) = cat.obter_identidade()? else {
            return Ok((Vec::new(), 0));
        };
        let Some(anel) = self.chaveiro.carregar_anel(&identidade.dono_id)? else {
            return Ok((Vec::new(), 0));
        };
        let estado = cat.reconstruir_estado_atual()?;
        let reg_par = exigir_par_autorizado_workspace(&cat, &estado, &par_pub, workspace_id)?;
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(caminho), &dev)?;
        registrar_dono_local_no_workspace(&conn, &identidade.dono_id);
        let ultimo_seq_p1 = max_seq_para_peer(&conn, &reg_par.device_id)?;

        let Some((v_vig, k_bytes)) = anel
            .k_workspace
            .get(workspace_id)
            .and_then(|m| m.iter().next_back())
            .map(|(&v, &k)| (v, k))
        else {
            return Ok((Vec::new(), ultimo_seq_p1));
        };
        let k_banc = ChaveSimetrica::de_bytes(k_bytes);
        let sk = SigningKey::from_bytes(&anel.device_ed25519_priv);
        let escopo_banc = crate::contratos_v1::escopo_workspace(&workspace_id);
        let wm = ler_estado_watermark(&conn, &reg_par.device_id)?;
        let mut cursor = wm.ultimo_seq_enviado.max(0);
        let mut lotes = Vec::new();
        for _ in 0..16 {
            let Some(lote) = ler_lote_para_peer(
                &conn,
                workspace_id,
                &reg_par.device_id,
                cursor,
                &k_banc,
                v_vig,
                &dev.device_id,
                &identidade.dono_id,
                &sk,
                |dev_id| {
                    let (autor_pub, v_relay) =
                        resolver_autor_para_relay(&estado, dev_id, &escopo_banc, v_vig)?;
                    let kb = anel.k_workspace_versao(workspace_id, v_relay)?;
                    Some((autor_pub, v_relay, ChaveSimetrica::de_bytes(*kb)))
                },
            )?
            else {
                break;
            };
            let mais = lote.mais_disponiveis;
            let fim = lote.seq_fim;
            lotes.push(lote);
            if !mais || fim <= cursor {
                break;
            }
            cursor = fim;
        }
        Ok((lotes, ultimo_seq_p1))
    }

    fn assinar_terminal_companion(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        workspace_id: String,
        terminal_id: String,
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) {
        let sub_id = self.prox_sub_id.fetch_add(1, Ordering::Relaxed);
        let chave = (par_pub, workspace_id.clone(), AlvoAssinaturaRpc::Terminal(terminal_id.clone()));
        let mapa = Arc::clone(&self.assinaturas_rpc);
        let chave_sub = chave.clone();
        let g = Arc::clone(self);
        let tx = tx_out.clone();
        let (pronto_tx, pronto_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            if pronto_rx.await.is_err() {
                return;
            }
            let bid = workspace_id.clone();
            let tid = terminal_id.clone();
            let preparado = tokio::task::spawn_blocking(move || {
                g.preparar_assinatura_terminal(par_pub, &bid, &tid)
            }).await;
            let enviar = |dados: &[u8], encerrado| {
                serde_json::to_vec(&MensagemRpc::CompanionTerminalSaida {
                    workspace_id: workspace_id.clone(),
                    terminal_id: terminal_id.clone(),
                    dados_b64: companion_rpc::b64(dados),
                    encerrado,
                }).expect("quadro de terminal só contém strings e booleano")
            };
            match preparado {
                Ok(Ok((historico, mut rx))) => {
                    if tx.send(enviar(&historico, false)).await.is_ok() {
                        loop {
                            match rx.recv().await {
                                Ok(dados) => {
                                    if tx.send(enviar(&dados, false)).await.is_err() { break; }
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => {
                                    let _ = tx.send(enviar(&[], true)).await;
                                    break;
                                }
                            }
                        }
                    }
                }
                Ok(Err(e)) => {
                    if let Ok(bytes) = serde_json::to_vec(&MensagemControleRede::ErroControle { mensagem: e.texto() }) {
                        let _ = tx.send(bytes).await;
                    }
                }
                Err(_) => {}
            }
            let mut mapa = mapa.lock().unwrap_or_else(|e| e.into_inner());
            if mapa.get(&chave_sub).is_some_and(|(id, _)| *id == sub_id) {
                mapa.remove(&chave_sub);
            }
        });
        // Registra antes de autorizar a leitura. Revogação e kill-switch podem cancelar
        // a tarefa inclusive enquanto ela confere as permissões ou prepara o histórico.
        if let Some((_, anterior)) = self.assinaturas_rpc.lock().unwrap_or_else(|e| e.into_inner())
            .insert(chave, (sub_id, task.abort_handle()))
        {
            anterior.abort();
        }
        let _ = pronto_tx.send(());
    }

    async fn tratar_mensagem_rpc(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        msg: MensagemRpc,
        tx_out: &mpsc::Sender<Vec<u8>>,
    ) {
        match msg {
            MensagemRpc::ConversaAssinar {
                workspace_id,
                conversa_uuid,
            } => {
                let g = Arc::clone(self);
                let bid = workspace_id.clone();
                let cu = conversa_uuid.clone();
                let conversa_uuid_log = conversa_uuid.clone();
                let prep = tokio::task::spawn_blocking(move || -> Result<(String, i64, i64, PapelDispositivo), String> {
                    let (reg, bancs, bloqueado) = g
                        .carregar_contexto_par_rpc_sync(&par_pub)
                        .map_err(|e| e.to_string())?;
                    let ctx = ContextoPoliticaRpc {
                        papel_autenticado: reg.papel,
                        par_pub_tls: par_pub,
                        controle_remoto_bloqueado: bloqueado,
                        workspaces_autorizados: &bancs,
                        companion_permitido: false,
                        agora_unix: agora_unix_secs(),
                        sha256_comando_real: None,
                        tipo_opcao_permissao: None,
                        spec_pergunta_pendente: None,
                        chave_p256_pinada: None,
                    };
                    validar_politica_rpc(&ctx, OperacaoPoliticaRpc::Assinar { workspace_id: &bid })
                        .map_err(|n| format!("{}: {}", n.codigo, n.motivo))?;
                    let caminho = g
                        .localizar_caminho_workspace_por_id(&bid)
                        .ok_or_else(|| format!("workspace '{bid}' não encontrado"))?;
                    let dev = DeviceLocal::carregar_ou_criar_em(&g.pasta_atelier)
                        .map_err(|e| e.to_string())?;
                    let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho), &dev)
                        .map_err(|e| e.to_string())?;
                    let conv_id = crate::conversa::banco::conversa_id_por_uuid(&conn, &cu)
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| format!("conversa '{cu}' não encontrada"))?;
                    let geracao = crate::conversa::banco::ler(&conn, conv_id)
                        .map(|l| l.mandatario_geracao)
                        .unwrap_or(0);
                    Ok((caminho, conv_id, geracao, reg.papel))
                })
                .await;

                match prep {
                    Ok(Ok((caminho, conv_id, mut geracao_atual, papel_assinante))) => {
                        // Companion: foto enxuta (última página leve, fatiada direto sem clonar o histórico)
                        // + deltas compactos; as páginas anteriores vêm sob demanda por `conversa_historico_req`.
                        // `Par` não muda nada.
                        let para_companion = papel_assinante == PapelDispositivo::Companion;
                        let origem_log = if para_companion { "companion" } else { "par" };
                        let assinatura = if para_companion {
                            crate::conversa::assinar_conversa_remota_com(
                                &caminho,
                                conv_id,
                                |foto, eventos| companion_rpc::preencher_foto_para_companion(foto, eventos, 0, false),
                            )
                        } else {
                            crate::conversa::assinar_conversa_remota(&caminho, conv_id)
                        };
                        match assinatura {
                            Ok((guard_remoto, mut rx_ev, foto_inicial, geracao_inicial)) => {
                                geracao_atual = geracao_inicial.max(geracao_atual);
                                let sub_id = self.prox_sub_id.fetch_add(1, Ordering::Relaxed);
                                let tx_stream = tx_out.clone();
                                let bid_ev = workspace_id.clone();
                                let cu_ev = conversa_uuid.clone();
                                let mapa_ref = Arc::clone(&self.assinaturas_rpc);
                                let chave = (par_pub, workspace_id.clone(), AlvoAssinaturaRpc::Conversa(conversa_uuid));
                                let chave_sub = chave.clone();

                                let (pronto_tx, pronto_rx) = oneshot::channel();
                                let task = tokio::spawn(async move {
                                    if pronto_rx.await.is_err() {
                                        return;
                                    }
                                    // Mantém o guard RAII vivo durante toda a assinatura remota!
                                    let _guard = guard_remoto;

                                    // M7: Envia foto inicial (`op: "tudo"`) imediatamente ao assinante
                                    // para sincronizar o quadro sem lacunas!
                                    let mut envio_ok = true;
                                    if let Some(bytes) =
                                        serializar_quadro_streaming(&bid_ev, &cu_ev, geracao_atual, foto_inicial)
                                        && tx_stream.send(bytes).await.is_err()
                                    {
                                        eprintln!(
                                            "atelier: {origem_log} assinatura cancelada (conversa {cu_ev}): fila de saída fechada ao enviar o snapshot"
                                        );
                                        envio_ok = false;
                                    }

                                    while envio_ok {
                                        match rx_ev.recv().await {
                                            Ok(texto) => {
                                                let mut evento: Value = serde_json::from_str(&texto)
                                                    .unwrap_or_else(|_| json!({ "bruto": texto }));
                                                if para_companion && evento["op"] == "tudo" {
                                                    companion_rpc::enxugar_foto_para_companion(&mut evento);
                                                } else if para_companion && evento["op"] == "meta" {
                                                    companion_rpc::filtrar_fila_para_companion(&mut evento);
                                                } else if para_companion
                                                    && evento["op"] == "ev"
                                                    && let Some(i) = evento["i"].as_u64()
                                                    && !evento["ev"].is_null()
                                                {
                                                    // bastidor (pensamento, retorno, ferramenta oculta) não vai ao celular
                                                    match companion_rpc::compactar_evento_companion(i as usize, &evento["ev"]) {
                                                        Some(compacto) => evento["ev"] = compacto,
                                                        None => continue,
                                                    }
                                                }
                                                if let Some(g) = evento
                                                    .get("conversa")
                                                    .and_then(|c| c.get("mandatario_geracao"))
                                                    .and_then(Value::as_i64)
                                                {
                                                    geracao_atual = g;
                                                }
                                                let Some(bytes) =
                                                    serializar_quadro_streaming(&bid_ev, &cu_ev, geracao_atual, evento)
                                                else {
                                                    continue;
                                                };
                                                if tx_stream.send(bytes).await.is_err() {
                                                    eprintln!(
                                                        "atelier: {origem_log} assinatura cancelada (conversa {cu_ev}): fila de saída fechada"
                                                    );
                                                    break;
                                                }
                                            }
                                            Err(broadcast::error::RecvError::Lagged(perdidos)) => {
                                                eprintln!(
                                                    "atelier: {origem_log} assinatura atrasou (conversa {cu_ev}): {perdidos} eventos perdidos; o app precisa recarregar"
                                                );
                                                if let Some(bytes) = serializar_quadro_streaming(
                                                    &bid_ev,
                                                    &cu_ev,
                                                    geracao_atual,
                                                    json!({ "op": "atrasou" }),
                                                ) && tx_stream.send(bytes).await.is_err()
                                                {
                                                    eprintln!(
                                                        "atelier: {origem_log} assinatura cancelada (conversa {cu_ev}): fila de saída fechada ao avisar atraso"
                                                    );
                                                    break;
                                                }
                                            }
                                            Err(broadcast::error::RecvError::Closed) => {
                                                // Sinaliza ao assinante (Companion/Par) que o canal fechou e precisa
                                                // re-assinar/recarregar o snapshot, em vez de morrer em silêncio.
                                                eprintln!(
                                                    "atelier: {origem_log} assinatura encerrada (conversa {cu_ev}): canal de eventos da conversa fechou"
                                                );
                                                if let Some(bytes) = serializar_quadro_streaming(
                                                    &bid_ev,
                                                    &cu_ev,
                                                    geracao_atual,
                                                    json!({ "op": "atrasou" }),
                                                ) {
                                                    let _ = tx_stream.send(bytes).await;
                                                }
                                                break;
                                            }
                                        }
                                    }
                                    let mut mapa =
                                        mapa_ref.lock().unwrap_or_else(|e| e.into_inner());
                                    if mapa.get(&chave_sub).is_some_and(|(id, _)| *id == sub_id) {
                                        mapa.remove(&chave_sub);
                                    }
                                });

                                let abort_h = task.abort_handle();
                                let antiga = self
                                    .assinaturas_rpc
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .insert(chave.clone(), (sub_id, abort_h));
                                if let Some((_, ant)) = antiga {
                                    ant.abort();
                                }
                                if para_companion {
                                    let g = Arc::clone(self);
                                    let bid = workspace_id;
                                    let recheck = tokio::task::spawn_blocking(move || {
                                        g.validar_workspace_companion_sync(par_pub, &bid)
                                    })
                                    .await;
                                    if !matches!(recheck, Ok(Ok(_))) {
                                        eprintln!(
                                            "atelier: companion assinatura cancelada (par {}, conversa {conversa_uuid_log}): workspace deixou de ser autorizado",
                                            abreviar_par_log(&par_pub)
                                        );
                                        let mut mapa = self
                                            .assinaturas_rpc
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        if mapa.get(&chave).is_some_and(|(id, _)| *id == sub_id) {
                                            mapa.remove(&chave);
                                        }
                                        return;
                                    }
                                }
                                let _ = pronto_tx.send(());
                            }
                            Err(e) => {
                                eprintln!(
                                    "atelier: {origem_log} conversa_assinar falhou (par {}, conversa {conversa_uuid_log}): {e}",
                                    abreviar_par_log(&par_pub)
                                );
                                if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                                    mensagem: format!("falha ao assinar conversa: {e}"),
                                }) {
                                    let _ = tx_out.send(b).await;
                                }
                            }
                        }
                    }
                    Ok(Err(e)) => {
                        eprintln!(
                            "atelier: rpc conversa_assinar recusado (par {}, conversa {conversa_uuid_log}): {e}",
                            abreviar_par_log(&par_pub)
                        );
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: e,
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "atelier: rpc conversa_assinar falhou internamente (par {}, conversa {conversa_uuid_log}): {e}",
                            abreviar_par_log(&par_pub)
                        );
                        if let Ok(b) = serde_json::to_vec(&MensagemControleRede::ErroControle {
                            mensagem: format!("erro interno em ConversaAssinar: {e}"),
                        }) {
                            let _ = tx_out.send(b).await;
                        }
                    }
                }
            }

            MensagemRpc::ConversaDesassinar {
                workspace_id,
                conversa_uuid,
            } => {
                let chave = (par_pub, workspace_id, AlvoAssinaturaRpc::Conversa(conversa_uuid));
                if let Some((_, h)) = self
                    .assinaturas_rpc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&chave)
                {
                    h.abort();
                }
            }

            MensagemRpc::ConversaCmd {
                request_uuid,
                workspace_id,
                conversa_uuid,
                geracao_esperada,
                acao,
                assinatura_permissao,
                assinatura_permissao_v2,
            } => {
                enum DecisaoCmdRpc {
                    ResponderImediato(MensagemRpc),
                    Despachar {
                        caminho: String,
                        conversa_id: i64,
                        papel: PapelDispositivo,
                        /// Anexos montados pelo servidor a partir de `anexos_uuids` (uploads do Companion).
                        anexos: Vec<Value>,
                        ids_anexos: Vec<String>,
                    },
                }

                let g = Arc::clone(self);
                let req_u = request_uuid.clone();
                let bid = workspace_id.clone();
                let cu = conversa_uuid.clone();
                let nome_acao_log = acao.nome_acao();
                let conversa_uuid_cmd_log = conversa_uuid.clone();
                let acao_val = acao.clone();
                let sig_val = assinatura_permissao.clone();
                let sig_v2_val = assinatura_permissao_v2.clone();

                let decisao = tokio::task::spawn_blocking(move || -> DecisaoCmdRpc {
                    let resp_erro = |codigo: &str, erro: String| {
                        DecisaoCmdRpc::ResponderImediato(MensagemRpc::ConversaCmdResp {
                            request_uuid: req_u.clone(),
                            ok: false,
                            erro: Some(erro),
                            codigo: Some(codigo.into()),
                            duplicata: false,
                            nova_geracao: None,
                            novo_mandatario_device_id: None,
                        })
                    };
                    let resp_erro_bastao = |codigo: &str,
                                            erro: String,
                                            linha_ref: &crate::conversa::banco::Linha,
                                            fallback_dev: Option<&str>| {
                        let mandatario = linha_ref.mandatario_device_id.trim();
                        let novo_mandatario = if !mandatario.is_empty() {
                            Some(mandatario.to_string())
                        } else {
                            fallback_dev
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                        };
                        DecisaoCmdRpc::ResponderImediato(MensagemRpc::ConversaCmdResp {
                            request_uuid: req_u.clone(),
                            ok: false,
                            erro: Some(erro),
                            codigo: Some(codigo.into()),
                            duplicata: false,
                            nova_geracao: u64::try_from(linha_ref.mandatario_geracao).ok(),
                            novo_mandatario_device_id: novo_mandatario,
                        })
                    };

                    let (reg, bancs, bloqueado) = match g.carregar_contexto_par_rpc_sync(&par_pub) {
                        Ok(v) => v,
                        Err(e) => return resp_erro("nao_autorizado", e.to_string()),
                    };
                    let Some(caminho) = g.localizar_caminho_workspace_por_id(&bid) else {
                        return resp_erro(
                            "bancada_nao_encontrada",
                            format!("workspace '{bid}' não encontrado"),
                        );
                    };
                    let dev = match DeviceLocal::carregar_ou_criar_em(&g.pasta_atelier) {
                        Ok(d) => d,
                        Err(e) => return resp_erro("erro_interno", e.to_string()),
                    };
                    let conn = match crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho), &dev) {
                        Ok(c) => c,
                        Err(e) => return resp_erro("erro_interno", e.to_string()),
                    };
                    let conv_id = match crate::conversa::banco::conversa_id_por_uuid(&conn, &cu) {
                        Ok(Some(id)) => id,
                        Ok(None) => {
                            return resp_erro(
                                "conversa_nao_encontrada",
                                format!("conversa '{cu}' não encontrada"),
                            );
                        }
                        Err(e) => return resp_erro("erro_interno", e.to_string()),
                    };
                    let (linha, _) = match crate::conversa::resumo_para_rpc(&caminho, conv_id) {
                        Ok(v) => v,
                        Err(e) => return resp_erro("erro_interno", e),
                    };

                    // C3: este aparelho só aceita ConversaCmd se for o mandatário local da conversa
                    // (e da raiz da árvore, caso seja filha).
                    if !crate::conversa::banco::eh_mandatario_local(&linha, &dev.device_id) {
                        return resp_erro_bastao(
                            "nao_eh_mandatario",
                            "este dispositivo não detém o bastão desta conversa".into(),
                            &linha,
                            None,
                        );
                    }
                    if let Ok(raiz_id) = crate::conversa::banco::raiz_da_arvore(&conn, conv_id)
                        && raiz_id != conv_id
                        && let Ok(raiz_linha) = crate::conversa::banco::ler(&conn, raiz_id)
                        && !crate::conversa::banco::eh_mandatario_local(&raiz_linha, &dev.device_id)
                    {
                        return resp_erro_bastao(
                            "nao_eh_mandatario",
                            "este dispositivo não detém o bastão desta conversa".into(),
                            &raiz_linha,
                            None,
                        );
                    }

                    // C2: a trava é estritamente local em ConfigLocal (jamais lida do `estado` sincronizado). A bancada
                    // já passou pela allowlist da política, então escrita e permissões vêm liberadas por padrão;
                    // só um celular marcado em `companions_somente_leitura` fica de fora.
                    let companion_permitido = {
                        let cfg = g.cfg.read().unwrap_or_else(|e| e.into_inner());
                        !cfg.local.companions_somente_leitura.contains(&reg.device_id)
                    };
                    let (sha256_real_opt, tipo_opcao_opt, spec_pergunta_opt) = match &acao_val {
                        AcaoConversaRemota::Permissao { evento, opcao, .. } => {
                            match crate::conversa::opcoes_e_comando_permissao(
                                &caminho, conv_id, *evento,
                            ) {
                                Ok(Some((cmd_opt, opcoes))) => {
                                    let sha = cmd_opt.as_deref().map(sha256_comando_hex);
                                    let tipo = opcoes
                                        .iter()
                                        .find(|o| o["id"].as_str() == Some(opcao.as_str()))
                                        .and_then(|o| o["tipo"].as_str().map(String::from));
                                    (sha, tipo, None)
                                }
                                _ => (None, None, None),
                            }
                        }
                        AcaoConversaRemota::Responder { evento, .. } => {
                            let spec = crate::conversa::spec_pergunta_pendente(
                                &caminho, conv_id, *evento,
                            )
                            .ok()
                            .flatten();
                            (None, None, spec)
                        }
                        _ => (None, None, None),
                    };

                    let chave_pinada_opt = if reg.papel == PapelDispositivo::Companion
                        && matches!(acao_val, AcaoConversaRemota::Permissao { .. })
                    {
                        match g.companion.chave_p256_pinada(&par_pub) {
                            Ok(k) => k,
                            Err(e) => {
                                return resp_erro("assinatura_permissao_invalida", e.texto());
                            }
                        }
                    } else {
                        None
                    };
                    let ctx = ContextoPoliticaRpc {
                        papel_autenticado: reg.papel,
                        par_pub_tls: par_pub,
                        controle_remoto_bloqueado: bloqueado,
                        workspaces_autorizados: &bancs,
                        companion_permitido,
                        agora_unix: agora_unix_secs(),
                        sha256_comando_real: sha256_real_opt.as_deref(),
                        tipo_opcao_permissao: tipo_opcao_opt.as_deref(),
                        spec_pergunta_pendente: spec_pergunta_opt.as_ref(),
                        chave_p256_pinada: chave_pinada_opt.as_deref(),
                    };
                    if let Err(neg) = validar_politica_rpc(
                        &ctx,
                        OperacaoPoliticaRpc::Cmd {
                            request_uuid: &req_u,
                            workspace_id: &bid,
                            conversa_uuid: &cu,
                            acao: &acao_val,
                            assinatura_permissao: sig_val.as_ref(),
                            assinatura_permissao_v2: sig_v2_val.as_ref(),
                        },
                    ) {
                        return resp_erro(neg.codigo, neg.motivo);
                    }

                    // C3: compara sempre `geracao_esperada == linha.mandatario_geracao` (inclusive quando 0!).
                    if geracao_esperada != linha.mandatario_geracao {
                        return resp_erro_bastao(
                            "geracao_divergente",
                            format!(
                                "geração esperada {} diverge da geração atual {}",
                                geracao_esperada, linha.mandatario_geracao
                            ),
                            &linha,
                            Some(&dev.device_id),
                        );
                    }

                    // Enviar: nunca vazio. Antes de reservar só as regras puras (texto/anexos vazios, formato e
                    // quantidade dos `anexos_uuids`, conversa aposentada); os uploads em si só são consultados e
                    // consumidos DEPOIS de `reservar_rpc_request` devolver `Reservado` (um retry com o mesmo
                    // `request_uuid` devolve a resposta persistida, mesmo após reiniciar o PC ou expirar o upload).
                    let mut ids_anexos: Vec<String> = Vec::new();
                    if let AcaoConversaRemota::Enviar { texto, anexos_uuids, referencias } = &acao_val {
                        if texto.trim().is_empty() && anexos_uuids.is_empty() && referencias.is_empty() {
                            return resp_erro(
                                "mensagem_vazia",
                                "a mensagem está vazia: escreva um texto ou anexe algo".into(),
                            );
                        }
                        if !anexos_uuids.is_empty() {
                            if let Err(e) = companion_rpc::uploads::validar_ids_anexos(anexos_uuids) {
                                return resp_erro(e.codigo, e.mensagem);
                            }
                            if linha.aposentada_em.is_some() {
                                return resp_erro(
                                    "conversa_aposentada",
                                    "esta conversa está aposentada: restaure-a no PC antes de enviar anexos".into(),
                                );
                            }
                            ids_anexos = anexos_uuids.clone();
                        }
                    }

                    match reservar_rpc_request(
                        &conn,
                        &req_u,
                        &cu,
                        linha.mandatario_geracao,
                        &reg.device_id,
                        acao_val.nome_acao(),
                    ) {
                        Ok(ReservaRpcRequest::Reservado) => {
                            // uma única seção crítica valida e consome TODOS os uploads; dois `enviar` concorrentes
                            // com o mesmo `upload_id` (request_uuid diferentes) nunca levam o mesmo anexo
                            let mut anexos_resolvidos: Vec<Value> = Vec::new();
                            if !ids_anexos.is_empty() {
                                match g.companion.reservar_e_consumir_anexos(
                                    &par_pub,
                                    &bid,
                                    &cu,
                                    linha.mandatario_geracao,
                                    &ids_anexos,
                                    &req_u,
                                ) {
                                    Ok(v) => anexos_resolvidos = v,
                                    Err(e) => {
                                        let resp = MensagemRpc::ConversaCmdResp {
                                            request_uuid: req_u.clone(),
                                            ok: false,
                                            erro: Some(e.mensagem),
                                            codigo: Some(e.codigo.into()),
                                            duplicata: false,
                                            nova_geracao: None,
                                            novo_mandatario_device_id: None,
                                        };
                                        let resp_json = serde_json::to_string(&resp).ok();
                                        let _ = concluir_rpc_request(&conn, &req_u, false, resp_json.as_deref());
                                        return DecisaoCmdRpc::ResponderImediato(resp);
                                    }
                                }
                            }
                            // G2: fixa a chave P-256 EXCLUSIVAMENTE em Permissao de Companion,
                            // DEPOIS de verificar_assinatura_permissao_v2 (em validar_politica_rpc)
                            // e DEPOIS de reservar_rpc_request retornar Reservado.
                            if reg.papel == PapelDispositivo::Companion
                                && matches!(acao_val, AcaoConversaRemota::Permissao { .. })
                                && let Some(v2) = sig_v2_val.as_ref()
                            {
                                let res_pin = companion_rpc::chave_efetiva_permissao_v2(
                                    chave_pinada_opt.as_deref(),
                                    v2,
                                )
                                .map_err(|m| ("assinatura_permissao_invalida", m.to_string()))
                                .and_then(|ponto| {
                                    g.companion
                                        .fixar_chave_p256(&par_pub, &ponto)
                                        .map(|_| ())
                                        .map_err(|e| ("erro_interno", e.texto()))
                                });
                                if let Err((cod, erro)) = res_pin {
                                    let resp = MensagemRpc::ConversaCmdResp {
                                        request_uuid: req_u.clone(),
                                        ok: false,
                                        erro: Some(erro),
                                        codigo: Some(cod.into()),
                                        duplicata: false,
                                        nova_geracao: None,
                                        novo_mandatario_device_id: None,
                                    };
                                    let resp_json = serde_json::to_string(&resp).ok();
                                    let _ = concluir_rpc_request(
                                        &conn,
                                        &req_u,
                                        false,
                                        resp_json.as_deref(),
                                    );
                                    return DecisaoCmdRpc::ResponderImediato(resp);
                                }
                            }
                            DecisaoCmdRpc::Despachar {
                                caminho,
                                conversa_id: conv_id,
                                papel: reg.papel,
                                anexos: anexos_resolvidos,
                                ids_anexos,
                            }
                        }
                        Ok(ReservaRpcRequest::Existente {
                            status,
                            resposta_json,
                        }) => {
                            let resp = resposta_json
                                .as_deref()
                                .and_then(|s| serde_json::from_str::<MensagemRpc>(s).ok())
                                .map(|m| match m {
                                    MensagemRpc::ConversaCmdResp {
                                        request_uuid,
                                        ok,
                                        erro,
                                        codigo,
                                        nova_geracao,
                                        novo_mandatario_device_id,
                                        ..
                                    } => MensagemRpc::ConversaCmdResp {
                                        request_uuid,
                                        ok,
                                        erro,
                                        codigo,
                                        duplicata: true,
                                        nova_geracao,
                                        novo_mandatario_device_id,
                                    },
                                    _ => MensagemRpc::ConversaCmdResp {
                                        request_uuid: req_u.clone(),
                                        ok: status == "concluido",
                                        erro: None,
                                        codigo: None,
                                        duplicata: true,
                                        nova_geracao: None,
                                        novo_mandatario_device_id: None,
                                    },
                                })
                                .unwrap_or(MensagemRpc::ConversaCmdResp {
                                    request_uuid: req_u.clone(),
                                    ok: status == "concluido",
                                    erro: (status != "concluido")
                                        .then(|| format!("requisição já registrada ({status})")),
                                    codigo: None,
                                    duplicata: true,
                                    nova_geracao: None,
                                    novo_mandatario_device_id: None,
                                });
                            DecisaoCmdRpc::ResponderImediato(resp)
                        }
                        Ok(ReservaRpcRequest::Conflito) => resp_erro(
                            "conflito_request_uuid",
                            "request_uuid já foi usado em outra conversa ou ação".into(),
                        ),
                        Err(e) => resp_erro("erro_interno", e.to_string()),
                    }
                })
                .await;

                let (origem_log, resposta) = match decisao {
                    Ok(DecisaoCmdRpc::ResponderImediato(r)) => ("rpc", r),
                    Ok(DecisaoCmdRpc::Despachar {
                        caminho,
                        conversa_id,
                        papel,
                        anexos: anexos_desp,
                        ids_anexos,
                    }) => {
                        let origem = if papel == PapelDispositivo::Companion { "companion" } else { "par" };
                        let res_exec: Result<(), (Option<&'static str>, String)> = match acao {
                            AcaoConversaRemota::Responder { evento, valor } => {
                                match usize::try_from(evento) {
                                    Ok(ev_idx) => {
                                        let (tx_r, rx_r) = oneshot::channel();
                                        match crate::conversa::enviar_cmd(
                                            &caminho,
                                            conversa_id,
                                            crate::conversa::Cmd::ResponderRemota {
                                                evento: ev_idx,
                                                valor,
                                                responder: tx_r,
                                            },
                                        ) {
                                            Ok(()) => match tokio::time::timeout(
                                                Duration::from_secs(10),
                                                rx_r,
                                            )
                                            .await
                                            {
                                                Ok(Ok(Ok(()))) => Ok(()),
                                                Ok(Ok(Err(e))) => Err((Some("pergunta_invalida"), e)),
                                                Ok(Err(_)) => Err((
                                                    Some("erro_ator"),
                                                    "ator encerrado ao responder pergunta".into(),
                                                )),
                                                Err(_) => Err((
                                                    Some("timeout"),
                                                    "tempo esgotado aguardando resposta de pergunta no ator".into(),
                                                )),
                                            },
                                            Err(e) => Err((Some("erro_ator"), e)),
                                        }
                                    }
                                    Err(_) => Err((Some("invalido"), "evento negativo".into())),
                                }
                            }
                            AcaoConversaRemota::Parar => crate::conversa::enviar_cmd(
                                &caminho,
                                conversa_id,
                                crate::conversa::Cmd::Parar,
                            )
                            .map_err(|e| (Some("erro_ator"), e)),
                            AcaoConversaRemota::TirarDaFila { id } => crate::conversa::enviar_cmd(
                                &caminho,
                                conversa_id,
                                crate::conversa::Cmd::TirarDaFila { id, editar: None },
                            )
                            .map_err(|e| (Some("erro_ator"), e)),
                            AcaoConversaRemota::Enviar {
                                texto,
                                anexos_uuids: _,
                                referencias,
                            } => {
                                // M4: defesa em profundidade anti-LFI ao resolver referências em Enviar.
                                let res_refs: Result<Vec<crate::conversa::referencias::Referencia>, (Option<&'static str>, String)> = (|| {
                                    super::rpc::validar_referencias_enviar_rpc(papel, &referencias)
                                        .map_err(|n| (Some(n.codigo), n.motivo))?;
                                    let mut refs = crate::conversa::referencias::extrair(&Value::Array(
                                        referencias,
                                    ));
                                    let workspace_path = Path::new(&caminho);
                                    for r in &mut refs {
                                        let Some(c) = r.caminho.as_deref() else {
                                            continue;
                                        };
                                        if c.starts_with("http://") || c.starts_with("https://") {
                                            continue;
                                        }
                                        if c.starts_with("@bancada/") || c.starts_with("@bancada\\") {
                                            let resolvido = crate::sync::tradutor::relativo_para_local(
                                                c,
                                                Some(workspace_path),
                                            )
                                            .map_err(|e| {
                                                (Some("referencia_caminho_proibido"), e.to_string())
                                            })?;
                                            if resolvido.trim().is_empty() {
                                                return Err((
                                                    Some("referencia_caminho_proibido"),
                                                    "caminho @bancada/ inválido em referência".into(),
                                                ));
                                            }
                                            r.caminho = Some(resolvido);
                                        } else if papel == PapelDispositivo::Companion {
                                            return Err((
                                                Some("referencia_caminho_proibido"),
                                                "companion só pode referenciar caminhos dentro de @bancada/".into(),
                                            ));
                                        }
                                    }
                                    Ok(refs)
                                })();
                                match res_refs {
                                    Ok(refs) => crate::conversa::enviar_cmd(
                                        &caminho,
                                        conversa_id,
                                        crate::conversa::Cmd::Enviar {
                                            texto,
                                            anexos: anexos_desp,
                                            referencias: refs,
                                            oculto: false,
                                            da_fila: None,
                                            retorno: None,
                                        },
                                    )
                                    .map_err(|e| (Some("erro_ator"), e)),
                                    Err(err) => Err(err),
                                }
                            }
                            AcaoConversaRemota::Permissao { evento, opcao, .. } => {
                                let (tx_p, rx_p) = oneshot::channel();
                                match crate::conversa::enviar_cmd(
                                    &caminho,
                                    conversa_id,
                                    crate::conversa::Cmd::PermissaoRemota {
                                        evento,
                                        opcao,
                                        responder: tx_p,
                                    },
                                ) {
                                    Ok(()) => match tokio::time::timeout(
                                        Duration::from_secs(10),
                                        rx_p,
                                    )
                                    .await
                                    {
                                        Ok(Ok(Ok(()))) => Ok(()),
                                        Ok(Ok(Err(e))) => Err((Some("permissao_recusada"), e)),
                                        Ok(Err(_)) => Err((
                                            Some("erro_ator"),
                                            "ator encerrado ao responder permissão".into(),
                                        )),
                                        Err(_) => Err((
                                            Some("timeout"),
                                            "tempo esgotado aguardando permissão no ator".into(),
                                        )),
                                    },
                                    Err(e) => Err((Some("erro_ator"), e)),
                                }
                            }
                            AcaoConversaRemota::Trocar { agente } => crate::conversa::enviar_cmd(
                                &caminho,
                                conversa_id,
                                crate::conversa::Cmd::Trocar { agente },
                            )
                            .map_err(|e| (Some("erro_ator"), e)),
                        };

                        let resp = match res_exec {
                            Ok(()) => MensagemRpc::ConversaCmdResp {
                                request_uuid: request_uuid.clone(),
                                ok: true,
                                erro: None,
                                codigo: None,
                                duplicata: false,
                                nova_geracao: None,
                                novo_mandatario_device_id: None,
                            },
                            Err((cod, erro)) => MensagemRpc::ConversaCmdResp {
                                request_uuid: request_uuid.clone(),
                                ok: false,
                                erro: Some(erro),
                                codigo: cod.map(String::from),
                                duplicata: false,
                                nova_geracao: None,
                                novo_mandatario_device_id: None,
                            },
                        };

                        let ok_fim = matches!(&resp, MensagemRpc::ConversaCmdResp { ok: true, .. });
                        // o despacho falhou: os anexos voltam a ficar livres para um novo pedido
                        if !ok_fim && !ids_anexos.is_empty() {
                            self.companion.devolver_uploads(&par_pub, &ids_anexos, &request_uuid);
                        }
                        let g_fim = Arc::clone(self);
                        let req_fim = request_uuid.clone();
                        let resp_json = serde_json::to_string(&resp).ok();
                        let _ = tokio::task::spawn_blocking(move || {
                            if let Ok(dev) = DeviceLocal::carregar_ou_criar_em(&g_fim.pasta_atelier)
                                && let Ok(conn) = crate::db::abrir_conexao_sync(
                                    &workspace::banco_da(&caminho),
                                    &dev,
                                )
                            {
                                let _ = concluir_rpc_request(
                                    &conn,
                                    &req_fim,
                                    ok_fim,
                                    resp_json.as_deref(),
                                );
                            }
                        })
                        .await;

                        (origem, resp)
                    }
                    Err(e) => (
                        "rpc",
                        MensagemRpc::ConversaCmdResp {
                            request_uuid,
                            ok: false,
                            erro: Some(format!("erro interno em ConversaCmd: {e}")),
                            codigo: Some("erro_interno".into()),
                            duplicata: false,
                            nova_geracao: None,
                            novo_mandatario_device_id: None,
                        },
                    ),
                };

                // recusas ficam no erros.log com `request_uuid` e código, NUNCA o texto da mensagem
                if let MensagemRpc::ConversaCmdResp { request_uuid, ok: false, codigo, erro, .. } = &resposta {
                    eprintln!(
                        "atelier: {origem_log} conversa_cmd '{nome_acao_log}' recusado (par {}, conversa {conversa_uuid_cmd_log}, request {request_uuid}): código={} {}",
                        abreviar_par_log(&par_pub),
                        codigo.as_deref().unwrap_or("-"),
                        if codigo.as_deref() == Some("erro_ator") {
                            String::new()
                        } else {
                            format!("motivo={}", erro.as_deref().unwrap_or("-").chars().take(160).collect::<String>())
                        },
                    );
                }
                if let Ok(bytes) = serde_json::to_vec(&resposta) {
                    let _ = tx_out.send(bytes).await;
                }
            }

            MensagemRpc::ChatChamar {
                request_uuid,
                canal_uuid,
                mensagem_uuid,
                chamado_uuid,
                agente_uuid,
                workspace_id,
                conversa_uuid,
                geracao_esperada,
                licenca,
            } => {
                let g = Arc::clone(self);
                let req_erro = request_uuid.clone();
                let resp = tokio::task::spawn_blocking(move || {
                    g.tratar_chat_chamar_sync(
                        par_pub,
                        &PedidoChatChamar {
                            request_uuid: &request_uuid,
                            canal_uuid: &canal_uuid,
                            mensagem_uuid: &mensagem_uuid,
                            chamado_uuid: &chamado_uuid,
                            agente_uuid: &agente_uuid,
                            workspace_id: &workspace_id,
                            conversa_uuid: &conversa_uuid,
                            geracao_esperada,
                            licenca,
                        },
                    )
                })
                .await
                .unwrap_or_else(|e| ChatChamarResp {
                    request_uuid: req_erro,
                    ok: false,
                    codigo: Some("erro_interno".into()),
                    erro: Some(format!("erro interno em ChatChamar: {e}")),
                    duplicata: false,
                });
                let quadro = MensagemRpc::ChatChamarResp {
                    request_uuid: resp.request_uuid,
                    ok: resp.ok,
                    codigo: resp.codigo,
                    erro: resp.erro,
                    duplicata: resp.duplicata,
                };
                if let Ok(bytes) = serde_json::to_vec(&quadro) {
                    let _ = tx_out.send(bytes).await;
                }
            }

            MensagemRpc::ChatChamarResp {
                request_uuid,
                ok,
                codigo,
                erro,
                duplicata,
            } => {
                let resp = ChatChamarResp {
                    request_uuid: request_uuid.clone(),
                    ok,
                    codigo: codigo.clone(),
                    erro: erro.clone(),
                    duplicata,
                };
                self.sync_chat
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .resolver_chamada(&par_pub, resp);
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "chat_chamar_resp",
                    "request_uuid": request_uuid,
                    "ok": ok,
                    "codigo": codigo,
                    "erro": erro,
                    "duplicata": duplicata,
                }));
            }

            MensagemRpc::ConversaAnexoReq {
                request_uuid,
                workspace_id,
                conversa_uuid,
                caminho_relativo,
            } => {
                let g = Arc::clone(self);
                let req_u = request_uuid.clone();
                let resp = tokio::task::spawn_blocking(move || -> MensagemRpc {
                    let (reg, bancs, bloqueado) = match g.carregar_contexto_par_rpc_sync(&par_pub) {
                        Ok(v) => v,
                        Err(e) => {
                            return MensagemRpc::ConversaAnexoResp {
                                request_uuid: req_u,
                                ok: false,
                                mime: None,
                                dados_b64: None,
                                erro: Some(e.to_string()),
                            };
                        }
                    };
                    let ctx = ContextoPoliticaRpc {
                        papel_autenticado: reg.papel,
                        par_pub_tls: par_pub,
                        controle_remoto_bloqueado: bloqueado,
                        workspaces_autorizados: &bancs,
                        companion_permitido: false,
                        agora_unix: agora_unix_secs(),
                        sha256_comando_real: None,
                        tipo_opcao_permissao: None,
                        spec_pergunta_pendente: None,
                        chave_p256_pinada: None,
                    };
                    if let Err(neg) = validar_politica_rpc(
                        &ctx,
                        OperacaoPoliticaRpc::Anexo {
                            workspace_id: &workspace_id,
                        },
                    ) {
                        return MensagemRpc::ConversaAnexoResp {
                            request_uuid: req_u,
                            ok: false,
                            mime: None,
                            dados_b64: None,
                            erro: Some(format!("{}: {}", neg.codigo, neg.motivo)),
                        };
                    }
                    let Some(caminho) = g.localizar_caminho_workspace_por_id(&workspace_id) else {
                        return MensagemRpc::ConversaAnexoResp {
                            request_uuid: req_u,
                            ok: false,
                            mime: None,
                            dados_b64: None,
                            erro: Some(format!("workspace '{workspace_id}' não encontrado")),
                        };
                    };
                    match ler_anexo_conversa_seguro(
                        Path::new(&caminho),
                        &conversa_uuid,
                        &caminho_relativo,
                    ) {
                        Ok((mime, dados_b64)) => MensagemRpc::ConversaAnexoResp {
                            request_uuid: req_u,
                            ok: true,
                            mime: Some(mime),
                            dados_b64: Some(dados_b64),
                            erro: None,
                        },
                        Err(e) => MensagemRpc::ConversaAnexoResp {
                            request_uuid: req_u,
                            ok: false,
                            mime: None,
                            dados_b64: None,
                            erro: Some(e),
                        },
                    }
                })
                .await
                .unwrap_or_else(|e| MensagemRpc::ConversaAnexoResp {
                    request_uuid,
                    ok: false,
                    mime: None,
                    dados_b64: None,
                    erro: Some(format!("erro interno ao ler anexo: {e}")),
                });

                if let Ok(bytes) = serde_json::to_vec(&resp) {
                    let _ = tx_out.send(bytes).await;
                }
            }

            MensagemRpc::ConversaBastaoPedir {
                request_uuid,
                workspace_id,
                conversa_uuid,
                forcar_parar,
            } => {
                let g = Arc::clone(self);
                let bid = workspace_id.clone();
                let cu = conversa_uuid.clone();
                let prep = tokio::task::spawn_blocking(
                    move || -> Result<(String, i64, String), String> {
                        let (reg, bancs, bloqueado) = g
                            .carregar_contexto_par_rpc_sync(&par_pub)
                            .map_err(|e| e.to_string())?;
                        let ctx = ContextoPoliticaRpc {
                            papel_autenticado: reg.papel,
                            par_pub_tls: par_pub,
                            controle_remoto_bloqueado: bloqueado,
                            workspaces_autorizados: &bancs,
                            companion_permitido: false,
                            agora_unix: agora_unix_secs(),
                            sha256_comando_real: None,
                            tipo_opcao_permissao: None,
                            spec_pergunta_pendente: None,
                            chave_p256_pinada: None,
                        };
                        validar_politica_rpc(
                            &ctx,
                            OperacaoPoliticaRpc::BastaoPedir { workspace_id: &bid },
                        )
                        .map_err(|n| format!("{}: {}", n.codigo, n.motivo))?;
                        let caminho = g
                            .localizar_caminho_workspace_por_id(&bid)
                            .ok_or_else(|| format!("workspace '{bid}' não encontrado"))?;
                        let dev = DeviceLocal::carregar_ou_criar_em(&g.pasta_atelier)
                            .map_err(|e| e.to_string())?;
                        let conn =
                            crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho), &dev)
                                .map_err(|e| e.to_string())?;
                        let conv_id = crate::conversa::banco::conversa_id_por_uuid(&conn, &cu)
                            .map_err(|e| e.to_string())?
                            .ok_or_else(|| format!("conversa '{cu}' não encontrada"))?;
                        Ok((caminho, conv_id, reg.device_id))
                    },
                )
                .await;

                let resposta = match prep {
                    Ok(Ok((caminho, conv_id, novo_device_id))) => {
                        let (tx_b, rx_b) = oneshot::channel();
                        match crate::conversa::enviar_cmd(
                            &caminho,
                            conv_id,
                            crate::conversa::Cmd::CederBastao {
                                novo_device_id,
                                forcar_parar,
                                responder: tx_b,
                            },
                        ) {
                            Ok(()) => match tokio::time::timeout(Duration::from_secs(15), rx_b).await
                            {
                                Ok(Ok(Ok(nova_geracao))) => {
                                    let g_dren = Arc::clone(self);
                                    let bid_dren = workspace_id.clone();
                                    let cam_dren = caminho.clone();
                                    let (lotes, ultimo_seq_p1) = tokio::task::spawn_blocking(move || {
                                        g_dren.drenar_lotes_p1_para_par_sync(
                                            par_pub, &bid_dren, &cam_dren,
                                        )
                                    })
                                    .await
                                    .ok()
                                    .and_then(Result::ok)
                                    .unwrap_or_default();

                                    for lote in lotes {
                                        if let Ok(b) =
                                            serde_json::to_vec(&MensagemP1::SyncOpsLote(lote))
                                        {
                                            let _ = tx_out.send(b).await;
                                        }
                                    }

                                    MensagemRpc::ConversaBastaoCeder {
                                        request_uuid,
                                        workspace_id,
                                        conversa_uuid,
                                        ok: true,
                                        nova_geracao,
                                        ultimo_seq_p1,
                                        motivo: None,
                                    }
                                }
                                Ok(Ok(Err(motivo))) => MensagemRpc::ConversaBastaoCeder {
                                    request_uuid,
                                    workspace_id,
                                    conversa_uuid,
                                    ok: false,
                                    nova_geracao: 0,
                                    ultimo_seq_p1: 0,
                                    motivo: Some(motivo),
                                },
                                Ok(Err(_)) => MensagemRpc::ConversaBastaoCeder {
                                    request_uuid,
                                    workspace_id,
                                    conversa_uuid,
                                    ok: false,
                                    nova_geracao: 0,
                                    ultimo_seq_p1: 0,
                                    motivo: Some("ator encerrado ao ceder Bastão".into()),
                                },
                                Err(_) => MensagemRpc::ConversaBastaoCeder {
                                    request_uuid,
                                    workspace_id,
                                    conversa_uuid,
                                    ok: false,
                                    nova_geracao: 0,
                                    ultimo_seq_p1: 0,
                                    motivo: Some("tempo esgotado aguardando cessão do Bastão".into()),
                                },
                            },
                            Err(e) => MensagemRpc::ConversaBastaoCeder {
                                request_uuid,
                                workspace_id,
                                conversa_uuid,
                                ok: false,
                                nova_geracao: 0,
                                ultimo_seq_p1: 0,
                                motivo: Some(e),
                            },
                        }
                    }
                    Ok(Err(motivo)) => MensagemRpc::ConversaBastaoCeder {
                        request_uuid,
                        workspace_id,
                        conversa_uuid,
                        ok: false,
                        nova_geracao: 0,
                        ultimo_seq_p1: 0,
                        motivo: Some(motivo),
                    },
                    Err(e) => MensagemRpc::ConversaBastaoCeder {
                        request_uuid,
                        workspace_id,
                        conversa_uuid,
                        ok: false,
                        nova_geracao: 0,
                        ultimo_seq_p1: 0,
                        motivo: Some(format!("erro interno em ConversaBastaoPedir: {e}")),
                    },
                };

                if let Ok(bytes) = serde_json::to_vec(&resposta) {
                    let _ = tx_out.send(bytes).await;
                }
            }

            MensagemRpc::HandoffTela {
                workspace_id,
                item_uuid,
                conversa_uuid,
                device_id: _,
                device_nome: _,
                atualizado_em,
            } => {
                let g = Arc::clone(self);
                let bid = workspace_id.clone();
                // Preenche `device_id` e `device_nome` EXCLUSIVAMENTE a partir do `RegistroDispositivo`
                // autenticado pela chave `par_pub` da conexão mTLS (ignorando valores do payload).
                let autenticado = tokio::task::spawn_blocking(move || -> Option<(String, String)> {
                    let Ok((reg, bancs, bloqueado)) = g.carregar_contexto_par_rpc_sync(&par_pub)
                    else {
                        return None;
                    };
                    let ctx = ContextoPoliticaRpc {
                        papel_autenticado: reg.papel,
                        par_pub_tls: par_pub,
                        controle_remoto_bloqueado: bloqueado,
                        workspaces_autorizados: &bancs,
                        companion_permitido: false,
                        agora_unix: agora_unix_secs(),
                        sha256_comando_real: None,
                        tipo_opcao_permissao: None,
                        spec_pergunta_pendente: None,
                        chave_p256_pinada: None,
                    };
                    if validar_politica_rpc(&ctx, OperacaoPoliticaRpc::HandoffTela { workspace_id: &bid })
                        .is_ok()
                    {
                        Some((reg.device_id, reg.nome))
                    } else {
                        None
                    }
                })
                .await
                .ok()
                .flatten();

                let Some((device_id, device_nome)) = autenticado else {
                    return;
                };

                let info = HandoffTelaInfo {
                    workspace_id: workspace_id.clone(),
                    item_uuid: item_uuid.clone(),
                    conversa_uuid: conversa_uuid.clone(),
                    device_id: device_id.clone(),
                    device_nome: device_nome.clone(),
                    atualizado_em: atualizado_em.clone(),
                };
                *self
                    .ultimo_handoff_recebido
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), info));

                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "handoff",
                    "bancada_id": workspace_id,
                    "item_uuid": item_uuid,
                    "conversa_uuid": conversa_uuid,
                    "device_id": device_id,
                    "device_nome": device_nome,
                    "atualizado_em": atualizado_em,
                }));
            }

            MensagemRpc::TelaAtencao {
                workspace_id,
                conversa_uuid,
                episodio_id,
                origem,
                resumo,
                ativo,
                ttl_segs,
            } => {
                // Validação estrita de limites do payload ANTES de tocar catálogo/disco.
                let ep_id = episodio_id.trim().to_string();
                if !tela_detector::validar_episodio_id(&ep_id) {
                    return;
                }
                if !tela_detector::origem_valida(&origem) {
                    return;
                }
                if ttl_segs > MAX_TTL_TELA_ATENCAO_SEGS {
                    return;
                }
                if resumo.chars().count() > MAX_RESUMO_CHARS {
                    return;
                }
                let resumo_limpo = tela_detector::sanitizar_resumo(&resumo);
                if ativo && resumo_limpo.is_empty() {
                    return;
                }
                let ws_id = match workspace_id {
                    Some(s) => {
                        let t = s.trim().to_string();
                        if t.chars().count() > 128 {
                            return;
                        }
                        (!t.is_empty()).then_some(t)
                    }
                    None => None,
                };
                let conv_uuid = match conversa_uuid {
                    Some(s) => {
                        let t = s.trim().to_string();
                        if t.chars().count() > 128 {
                            return;
                        }
                        (!t.is_empty()).then_some(t)
                    }
                    None => None,
                };

                // Identidade (`device_id`, `device_nome`) derivada EXCLUSIVAMENTE do `par_pub` mTLS.
                let g = Arc::clone(self);
                let autenticado = tokio::task::spawn_blocking(move || -> Option<(String, String)> {
                    let Ok((reg, bancs, bloqueado)) = g.carregar_contexto_par_rpc_sync(&par_pub)
                    else {
                        return None;
                    };
                    let ctx = ContextoPoliticaRpc {
                        papel_autenticado: reg.papel,
                        par_pub_tls: par_pub,
                        controle_remoto_bloqueado: bloqueado,
                        workspaces_autorizados: &bancs,
                        companion_permitido: false,
                        agora_unix: agora_unix_secs(),
                        sha256_comando_real: None,
                        tipo_opcao_permissao: None,
                        spec_pergunta_pendente: None,
                        chave_p256_pinada: None,
                    };
                    if validar_politica_rpc(&ctx, OperacaoPoliticaRpc::TelaAtencao).is_ok() {
                        Some((reg.device_id, reg.nome))
                    } else {
                        None
                    }
                })
                .await
                .ok()
                .flatten();

                let Some((device_id, device_nome)) = autenticado else {
                    return;
                };

                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "tela_atencao",
                    "device_id": device_id,
                    "device_nome": device_nome,
                    "workspace_id": ws_id,
                    "conversa_uuid": conv_uuid,
                    "episodio_id": ep_id,
                    "origem": origem,
                    "resumo": resumo_limpo,
                    "ativo": ativo,
                    "ttl_segs": ttl_segs,
                }));
            }

            MensagemRpc::ConversaStreaming {
                workspace_id,
                conversa_uuid,
                mandatario_geracao,
                evento,
            } => {
                // M7: Valida que o `par_pub` autenticado no mTLS corresponde ao `mandatario_device_id`
                // atual da conversa (descartando silenciosamente `ConversaStreaming` forjado).
                let g = Arc::clone(self);
                let bid = workspace_id.clone();
                let cu = conversa_uuid.clone();
                let autorizado = tokio::task::spawn_blocking(move || -> bool {
                    let Ok((reg, _, _)) = g.carregar_contexto_par_rpc_sync(&par_pub) else {
                        return false;
                    };
                    let Some(caminho) = g.localizar_caminho_workspace_por_id(&bid) else {
                        return false;
                    };
                    let arq = workspace::banco_da(&caminho);
                    let Ok(conn) = Connection::open_with_flags(
                        &arq,
                        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    ) else {
                        return false;
                    };
                    let Ok(Some(conv_id)) =
                        crate::conversa::banco::conversa_id_por_uuid(&conn, &cu)
                    else {
                        return false;
                    };
                    let Ok(linha) = crate::conversa::banco::ler(&conn, conv_id) else {
                        return false;
                    };
                    let raiz_id = crate::conversa::banco::raiz_da_arvore(&conn, conv_id)
                        .unwrap_or(conv_id);
                    let raiz = if raiz_id == conv_id {
                        linha.clone()
                    } else {
                        crate::conversa::banco::ler(&conn, raiz_id).unwrap_or_else(|_| linha.clone())
                    };
                    let mandatario_atual = if !raiz.mandatario_device_id.trim().is_empty() {
                        raiz.mandatario_device_id
                    } else {
                        linha.mandatario_device_id
                    };
                    !mandatario_atual.trim().is_empty() && mandatario_atual == reg.device_id
                })
                .await
                .unwrap_or(false);

                if !autorizado {
                    return;
                }

                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "conversa_streaming",
                    "bancada_id": workspace_id,
                    "conversa_uuid": conversa_uuid,
                    "mandatario_geracao": mandatario_geracao,
                    "dados": evento,
                }));
            }

            MensagemRpc::ConversaCmdResp {
                request_uuid,
                ok,
                erro,
                codigo,
                duplicata,
                nova_geracao,
                novo_mandatario_device_id,
            } => {
                let resp = ConversaCmdResp {
                    request_uuid: request_uuid.clone(),
                    ok,
                    erro: erro.clone(),
                    codigo: codigo.clone(),
                    duplicata,
                    nova_geracao,
                    novo_mandatario_device_id: novo_mandatario_device_id.clone(),
                };
                let tx_opt = {
                    let mut pends = self
                        .rpcs_cmd_pendentes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if pends
                        .get(&request_uuid)
                        .is_some_and(|(esp, _)| esp == &par_pub)
                    {
                        pends.remove(&request_uuid).map(|(_, tx)| tx)
                    } else {
                        None
                    }
                };
                if let Some(tx) = tx_opt {
                    let _ = tx.send(resp);
                }
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "conversa_cmd_resp",
                    "request_uuid": request_uuid,
                    "ok": ok,
                    "erro": erro,
                    "codigo": codigo,
                    "duplicata": duplicata,
                    "nova_geracao": nova_geracao,
                    "novo_mandatario_device_id": novo_mandatario_device_id,
                }));
            }

            MensagemRpc::ConversaAnexoResp {
                request_uuid,
                ok,
                mime,
                dados_b64,
                erro,
            } => {
                let resp = ConversaAnexoResp {
                    request_uuid: request_uuid.clone(),
                    ok,
                    mime: mime.clone(),
                    dados_b64: dados_b64.clone(),
                    erro: erro.clone(),
                };
                let tx_opt = {
                    let mut pends = self
                        .anexos_pendentes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if pends
                        .get(&request_uuid)
                        .is_some_and(|(esp, _)| esp == &par_pub)
                    {
                        pends.remove(&request_uuid).map(|(_, tx)| tx)
                    } else {
                        None
                    }
                };
                if let Some(tx) = tx_opt {
                    let _ = tx.send(resp);
                }
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "conversa_anexo_resp",
                    "request_uuid": request_uuid,
                    "ok": ok,
                    "mime": mime,
                    "dados_b64": dados_b64,
                    "erro": erro,
                }));
            }

            MensagemRpc::ConversaBastaoCeder {
                request_uuid,
                workspace_id,
                conversa_uuid,
                ok,
                nova_geracao,
                ultimo_seq_p1,
                motivo,
            } => {
                let resp = ConversaBastaoCeder {
                    request_uuid: request_uuid.clone(),
                    workspace_id: workspace_id.clone(),
                    conversa_uuid: conversa_uuid.clone(),
                    ok,
                    nova_geracao,
                    ultimo_seq_p1,
                    motivo: motivo.clone(),
                };
                let tx_opt = {
                    let mut pends = self
                        .bastoes_pendentes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if pends
                        .get(&request_uuid)
                        .is_some_and(|(esp, _)| esp == &par_pub)
                    {
                        pends.remove(&request_uuid).map(|(_, tx)| tx)
                    } else {
                        None
                    }
                };
                if let Some(tx) = tx_opt {
                    let _ = tx.send(resp);
                }
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "conversa_bastao_ceder",
                    "request_uuid": request_uuid,
                    "bancada_id": workspace_id,
                    "conversa_uuid": conversa_uuid,
                    "ok": ok,
                    "nova_geracao": nova_geracao,
                    "ultimo_seq_p1": ultimo_seq_p1,
                    "motivo": motivo,
                }));
            }
            MensagemRpc::CompanionTerminalAssinar { workspace_id, terminal_id } => {
                self.assinar_terminal_companion(par_pub, workspace_id, terminal_id, tx_out);
            }
            MensagemRpc::CompanionTerminalDesassinar { workspace_id, terminal_id } => {
                let chave = (par_pub, workspace_id, AlvoAssinaturaRpc::Terminal(terminal_id));
                if let Some((_, tarefa)) = self.assinaturas_rpc.lock().unwrap_or_else(|e| e.into_inner()).remove(&chave) {
                    tarefa.abort();
                }
            }
            // Companion Android v0.6.0: quadros tratados em `companion_rpc.rs`; respostas/eventos recebidos são ignorados.
            m @ (MensagemRpc::CompanionHello { .. }
            | MensagemRpc::CompanionMesasListarReq { .. }
            | MensagemRpc::CompanionDocumentoLerReq { .. }
            | MensagemRpc::CompanionDocumentosListarReq(_)
            | MensagemRpc::CompanionTerminalListarReq { .. }
            | MensagemRpc::CompanionTerminalAbrirReq { .. }
            | MensagemRpc::CompanionTerminalEscreverReq { .. }
            | MensagemRpc::CompanionTerminalRedimensionar { .. }
            | MensagemRpc::CompanionTerminalFecharReq { .. }
            | MensagemRpc::ConversaListarReq { .. }
            | MensagemRpc::ConversaHistoricoReq { .. }
            | MensagemRpc::ConversaExplorarReq { .. }
            | MensagemRpc::ConversaArquivoAbrirReq { .. }
            | MensagemRpc::ConversaArquivoChunkPedido { .. }
            | MensagemRpc::ConversaUploadIniciar { .. }
            | MensagemRpc::ConversaUploadChunk { .. }
            | MensagemRpc::ConversaUploadFinalizar { .. }
            | MensagemRpc::ConversaUploadCancelar { .. }
            | MensagemRpc::DitadoIniciar { .. }
            | MensagemRpc::DitadoAudio { .. }
            | MensagemRpc::DitadoFinalizar { .. }
            | MensagemRpc::DitadoCancelar { .. }
            | MensagemRpc::ConversaPlanoReq { .. }
            | MensagemRpc::SwarmCanaisListarReq { .. }
            | MensagemRpc::SwarmCanalLerReq { .. }
            | MensagemRpc::SwarmCanalResponderReq { .. }
            | MensagemRpc::SinalAtencaoAssinar { .. }
            | MensagemRpc::SinalAtencaoAck { .. }) => {
                self.tratar_rpc_companion(par_pub, m, tx_out).await;
            }
            MensagemRpc::CompanionHelloResp { .. }
            | MensagemRpc::CompanionEstadoRede { .. }
            | MensagemRpc::CompanionMesasListarResp { .. }
            | MensagemRpc::CompanionDocumentoLerResp { .. }
            | MensagemRpc::CompanionDocumentosListarResp(_)
            | MensagemRpc::CompanionTerminalListarResp { .. }
            | MensagemRpc::CompanionTerminalAbrirResp { .. }
            | MensagemRpc::CompanionTerminalEscreverResp { .. }
            | MensagemRpc::CompanionTerminalFecharResp { .. }
            | MensagemRpc::CompanionTerminalSaida { .. }
            | MensagemRpc::ConversaListarResp { .. }
            | MensagemRpc::ConversaHistoricoResp { .. }
            | MensagemRpc::ConversaExplorarResp { .. }
            | MensagemRpc::ConversaArquivoAbrirResp { .. }
            | MensagemRpc::ConversaArquivoChunkResp { .. }
            | MensagemRpc::ConversaUploadIniciarResp { .. }
            | MensagemRpc::ConversaUploadChunkResp { .. }
            | MensagemRpc::ConversaUploadFinalizarResp { .. }
            | MensagemRpc::ConversaUploadCancelarResp { .. }
            | MensagemRpc::DitadoIniciarResp { .. }
            | MensagemRpc::DitadoAudioResp { .. }
            | MensagemRpc::DitadoFinalizarResp { .. }
            | MensagemRpc::DitadoCancelarResp { .. }
            | MensagemRpc::ConversaPlanoResp { .. }
            | MensagemRpc::SwarmCanaisListarResp { .. }
            | MensagemRpc::SwarmCanalLerResp { .. }
            | MensagemRpc::SwarmCanalResponderResp { .. }
            | MensagemRpc::SinalAtencao { .. } => {}
        }
    }

    // ---------- Cliente RPC, Assumir aqui (online + offline) e Handoff de tela (Passo 4) ----------

    fn resolver_contexto_mandatario_sync(
        &self,
        workspace_caminho: &str,
        conversa_id: i64,
    ) -> ResRede<ContextoMandatarioConversa> {
        let arq = workspace::banco_da(workspace_caminho);
        if !arq.exists() {
            return Err(ErroRede::Invalido(format!(
                "banco da bancada não encontrado em '{workspace_caminho}'"
            )));
        }
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&arq, &dev)
            .map_err(|e| ErroRede::Banco(e.to_string()))?;

        let workspace_id: String = conn
            .query_row(
                "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| ErroRede::Banco(e.to_string()))?
            .unwrap_or_default();

        let linha = crate::conversa::banco::ler(&conn, conversa_id)
            .map_err(|e| ErroRede::Invalido(e.to_string()))?;
        let raiz_id = crate::conversa::banco::raiz_da_arvore(&conn, conversa_id)
            .map_err(|e| ErroRede::Banco(e.to_string()))?;
        let raiz = if raiz_id == conversa_id {
            linha.clone()
        } else {
            crate::conversa::banco::ler(&conn, raiz_id)
                .map_err(|e| ErroRede::Banco(e.to_string()))?
        };
        let conversa_uuid = crate::conversa::banco::uuid_da_conversa(&conn, conversa_id)
            .map_err(|e| ErroRede::Banco(e.to_string()))?;
        let inbox_workspace: u64 = conn
            .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as u64;

        let mandatario_device_id = if !raiz.mandatario_device_id.trim().is_empty() {
            raiz.mandatario_device_id.clone()
        } else if !linha.mandatario_device_id.trim().is_empty() {
            linha.mandatario_device_id.clone()
        } else {
            dev.device_id.clone()
        };
        let mandatario_geracao = raiz.mandatario_geracao.max(linha.mandatario_geracao);
        let eh_local = mandatario_device_id.is_empty() || mandatario_device_id == dev.device_id;

        let mut mandatario_pub = None;
        let mut mandatario_nome = if eh_local { Some(dev.nome.clone()) } else { None };
        let caminho_cat = self.caminho_catalogo();
        if caminho_cat.exists()
            && let Ok(cat) = CatalogoDono::abrir(&caminho_cat)
            && let Ok(estado) = cat.reconstruir_estado_atual()
            && let Some(reg) = estado
                .dispositivos
                .values()
                .find(|r| r.device_id == mandatario_device_id)
        {
            mandatario_pub = Some(reg.device_pub);
            mandatario_nome = Some(reg.nome.clone());
        }

        let mandatario_online = if eh_local {
            true
        } else if let Some(pk) = mandatario_pub {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.get(&pk).is_some_and(|lista| {
                lista
                    .iter()
                    .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
            })
        } else {
            false
        };

        Ok(ContextoMandatarioConversa {
            workspace_id,
            conversa_uuid,
            raiz_id,
            linha,
            raiz,
            local_device_id: dev.device_id,
            mandatario_device_id,
            mandatario_geracao,
            mandatario_pub,
            mandatario_nome,
            mandatario_online,
            eh_local,
            inbox_workspace,
        })
    }

    fn p1_em_dia_para_workspace(
        &self,
        workspace_id: &str,
        workspace_caminho: &str,
        inbox_workspace: u64,
    ) -> bool {
        if inbox_workspace > 0 {
            return false;
        }
        let estado_rede = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado.clone()
        };
        if estado_rede != "ativa" || workspace_id.trim().is_empty() {
            return true;
        }
        let pares_online: Vec<[u8; 32]> = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.iter()
                .filter_map(|(pk, lista)| {
                    lista
                        .iter()
                        .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
                        .then_some(*pk)
                })
                .collect()
        };
        if pares_online.is_empty() {
            return true;
        }
        let rastreador_snap = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let caminho_cat = self.caminho_catalogo();
        let Ok(cat) = CatalogoDono::abrir(&caminho_cat) else {
            return true;
        };
        let Ok(estado) = cat.reconstruir_estado_atual() else {
            return true;
        };
        for par_pub in pares_online {
            let Some(reg) = estado.dispositivos.get(&par_pub) else {
                continue;
            };
            if reg.status != EstadoDispositivo::Ativo
                || matches!(
                    reg.papel,
                    PapelDispositivo::Librarian | PapelDispositivo::Companion
                )
            {
                continue;
            }
            let Ok(autorizadas) = workspaces_autorizados_para_par(&cat, &estado, reg) else {
                continue;
            };
            if !autorizadas.iter().any(|b| b == workspace_id) {
                continue;
            }
            if rastreador_snap.workspace_ausente_no_par(workspace_id, &par_pub) {
                continue;
            }
            match rastreador_snap.fronteira(workspace_id, &par_pub) {
                Some(f) if f.em_dia => {}
                _ => return false,
            }
            let arq = workspace::banco_da(workspace_caminho);
            if arq.exists()
                && let Ok(conn) = Connection::open_with_flags(
                    &arq,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                && contar_pendencias_workspace(&conn, std::slice::from_ref(&reg.device_id))
                    .unwrap_or(0)
                    > 0
            {
                return false;
            }
        }
        true
    }

    async fn aguardar_fronteira_p1_ate_seq(
        &self,
        workspace_id: &str,
        workspace_caminho: &str,
        par_pub: [u8; 32],
        mandatario_device_id: &str,
        seq_alvo: i64,
    ) -> ResRede<()> {
        let prazo = Instant::now() + Duration::from_secs(10);
        loop {
            let fronteira_ok = if seq_alvo <= 0 {
                true
            } else {
                let guard = self.fronteira_p1.lock().unwrap_or_else(|e| e.into_inner());
                guard.fronteira(workspace_id, &par_pub).is_some_and(|f| {
                    f.aplicado_ate_seq >= seq_alvo && f.inbox_pendentes == 0 && f.sem_lacunas
                })
            };

            let arq = workspace::banco_da(workspace_caminho);
            let dev_m = mandatario_device_id.to_string();
            let (inbox_zero, wm_ok) = tokio::task::spawn_blocking(move || {
                let Ok(conn) = Connection::open_with_flags(
                    &arq,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                ) else {
                    return (false, false);
                };
                let inbox: i64 = conn
                    .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                    .unwrap_or(1);
                let wm = ler_ultimo_seq_recebido(&conn, &dev_m).unwrap_or(0);
                (inbox == 0, seq_alvo <= 0 || wm >= seq_alvo)
            })
            .await
            .unwrap_or((false, false));

            if inbox_zero && (fronteira_ok || wm_ok) {
                return Ok(());
            }

            if Instant::now() >= prazo {
                return Err(ErroRede::Timeout(format!(
                    "tempo esgotado aguardando fronteira P1 da bancada '{workspace_id}' atingir seq {seq_alvo}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Assina streaming efêmero de uma conversa no dispositivo mandatário online (`ConversaAssinar`).
    pub async fn assinar_conversa_remota(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
    ) -> ResRede<()> {
        let g = Arc::clone(self);
        let cam = workspace_caminho.to_string();
        let ctx = tokio::task::spawn_blocking(move || {
            g.resolver_contexto_mandatario_sync(&cam, conversa_id)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao resolver mandatário da conversa: {e}")))??;

        if ctx.eh_local {
            return Ok(());
        }
        let par_pub = ctx.mandatario_pub.filter(|_| ctx.mandatario_online).ok_or_else(|| {
            ErroRede::Transporte("o dispositivo mandatário desta conversa está offline".into())
        })?;
        // Prioriza em P0 eventuais anexos remotos da conversa aberta fora da thread async (M5).
        let g_p0 = Arc::clone(self);
        let bid_p0 = ctx.workspace_id.clone();
        let pref_p0 = format!("conversas/{}", ctx.conversa_uuid);
        let _ = tokio::task::spawn_blocking(move || g_p0.enfileirar_pasta_p0(&bid_p0, &pref_p0)).await;
        self.enviar_rpc_para_par(
            &par_pub,
            &MensagemRpc::ConversaAssinar {
                workspace_id: ctx.workspace_id,
                conversa_uuid: ctx.conversa_uuid,
            },
        )
        .await
    }

    /// Encerra assinatura de streaming efêmero no dispositivo mandatário online (`ConversaDesassinar`).
    pub async fn desassinar_conversa_remota(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
    ) -> ResRede<()> {
        let g = Arc::clone(self);
        let cam = workspace_caminho.to_string();
        let ctx = tokio::task::spawn_blocking(move || {
            g.resolver_contexto_mandatario_sync(&cam, conversa_id)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao resolver mandatário da conversa: {e}")))??;

        if ctx.eh_local {
            return Ok(());
        }
        let Some(par_pub) = ctx.mandatario_pub.filter(|_| ctx.mandatario_online) else {
            return Ok(());
        };
        let _ = self
            .enviar_rpc_para_par(
                &par_pub,
                &MensagemRpc::ConversaDesassinar {
                    workspace_id: ctx.workspace_id,
                    conversa_uuid: ctx.conversa_uuid,
                },
            )
            .await;
        Ok(())
    }

    /// Envia um comando remoto idempotente (`ConversaCmd`) ao mandatário online e aguarda
    /// `ConversaCmdResp` com timeout de 15 segundos.
    pub async fn enviar_cmd_conversa_remota(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
        acao: AcaoConversaRemota,
        request_uuid: Option<String>,
    ) -> ResRede<ConversaCmdResp> {
        let req_uuid = request_uuid
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let g = Arc::clone(self);
        let cam = workspace_caminho.to_string();
        let ctx = tokio::task::spawn_blocking(move || {
            g.resolver_contexto_mandatario_sync(&cam, conversa_id)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao resolver mandatário da conversa: {e}")))??;

        if ctx.eh_local {
            return Err(ErroRede::Invalido(
                "esta conversa já pertence a este dispositivo".into(),
            ));
        }
        let par_pub = ctx.mandatario_pub.filter(|_| ctx.mandatario_online).ok_or_else(|| {
            ErroRede::Transporte("o dispositivo mandatário desta conversa está offline".into())
        })?;

        let (tx, rx) = oneshot::channel();
        self.rpcs_cmd_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_uuid.clone(), (par_pub, tx));

        let envio = self
            .enviar_rpc_para_par(
                &par_pub,
                &MensagemRpc::ConversaCmd {
                    request_uuid: req_uuid.clone(),
                    workspace_id: ctx.workspace_id,
                    conversa_uuid: ctx.conversa_uuid,
                    geracao_esperada: ctx.mandatario_geracao,
                    acao,
                    assinatura_permissao: None,
                    assinatura_permissao_v2: None,
                },
            )
            .await;

        if let Err(e) = envio {
            self.rpcs_cmd_pendentes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_uuid);
            return Err(e);
        }

        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err(ErroRede::Transporte(
                "conexão com o dispositivo mandatário foi encerrada antes da resposta".into(),
            )),
            Err(_) => {
                self.rpcs_cmd_pendentes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_uuid);
                Err(ErroRede::Timeout(
                    "tempo esgotado aguardando resposta do comando remoto (15s)".into(),
                ))
            }
        }
    }

    /// Solicita leitura pontual de um anexo de conversa ao mandatário online (`ConversaAnexoReq`).
    pub async fn solicitar_anexo_conversa_remota(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
        caminho_relativo: String,
        request_uuid: Option<String>,
    ) -> ResRede<ConversaAnexoResp> {
        let req_uuid = request_uuid
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let g = Arc::clone(self);
        let cam = workspace_caminho.to_string();
        let ctx = tokio::task::spawn_blocking(move || {
            g.resolver_contexto_mandatario_sync(&cam, conversa_id)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao resolver mandatário da conversa: {e}")))??;

        if ctx.eh_local {
            return Err(ErroRede::Invalido(
                "esta conversa já pertence a este dispositivo".into(),
            ));
        }
        let par_pub = ctx.mandatario_pub.filter(|_| ctx.mandatario_online).ok_or_else(|| {
            ErroRede::Transporte("o dispositivo mandatário desta conversa está offline".into())
        })?;

        let (tx, rx) = oneshot::channel();
        self.anexos_pendentes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_uuid.clone(), (par_pub, tx));

        let envio = self
            .enviar_rpc_para_par(
                &par_pub,
                &MensagemRpc::ConversaAnexoReq {
                    request_uuid: req_uuid.clone(),
                    workspace_id: ctx.workspace_id,
                    conversa_uuid: ctx.conversa_uuid,
                    caminho_relativo,
                },
            )
            .await;

        if let Err(e) = envio {
            self.anexos_pendentes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_uuid);
            return Err(e);
        }

        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err(ErroRede::Transporte(
                "conexão com o dispositivo mandatário foi encerrada ao baixar anexo".into(),
            )),
            Err(_) => {
                self.anexos_pendentes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_uuid);
                Err(ErroRede::Timeout(
                    "tempo esgotado aguardando anexo remoto (15s)".into(),
                ))
            }
        }
    }

    /// Executa a pré-checagem completa de `Assumir aqui` (CLI, MCPs, mapeamento `cwd`,
    /// avisos cross-OS, estado do mandatário e fronteira P1).
    pub fn pre_checar_assumir(
        &self,
        workspace_caminho: &str,
        conversa_id: i64,
    ) -> ResRede<PreChecagemAssumirUi> {
        self.pre_checar_assumir_com_override(workspace_caminho, conversa_id, None)
    }

    /// Variante testável de [`Self::pre_checar_assumir`] com override determinístico de CLI.
    pub fn pre_checar_assumir_com_override(
        &self,
        workspace_caminho: &str,
        conversa_id: i64,
        cli_disponivel_override: Option<bool>,
    ) -> ResRede<PreChecagemAssumirUi> {
        let ctx = self.resolver_contexto_mandatario_sync(workspace_caminho, conversa_id)?;
        let mapeamentos = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.local.mapeamento_cwd.clone()
        };
        let os_atual = os_normalizado().to_string();
        let ultimo_os = if !ctx.raiz.ultimo_os.trim().is_empty() {
            ctx.raiz.ultimo_os.clone()
        } else {
            ctx.linha.ultimo_os.clone()
        };

        let cwd_origem = cwd_efetivo_ou_origem(&ctx.linha, &ctx.raiz);

        let local = crate::conversa::cross_os::pre_checar_local_com_override(
            &ctx.linha.agente,
            cwd_origem.as_deref(),
            Path::new(workspace_caminho),
            &mapeamentos,
            &os_atual,
            &ultimo_os,
            cli_disponivel_override,
        );
        let p1_em_dia =
            self.p1_em_dia_para_workspace(&ctx.workspace_id, workspace_caminho, ctx.inbox_workspace);

        let motivo_bloqueio = if !local.cli_ok {
            Some(local.cli_motivo.unwrap_or_else(|| {
                format!(
                    "O CLI do agente {} não está pronto nesta máquina.",
                    crate::conversa::agentes::nome(&ctx.linha.agente)
                )
            }))
        } else if !local.mcps_faltando.is_empty() {
            Some(format!(
                "Faltam servidores MCP configurados nesta máquina: {}.",
                local.mcps_faltando.join(", ")
            ))
        } else if local.precisa_mapear_cwd {
            Some(format!(
                "A pasta de trabalho '{}' não existe neste computador; escolha a pasta local equivalente antes de assumir.",
                local.cwd_origem.as_deref().unwrap_or("")
            ))
        } else if !ctx.mandatario_online && ctx.inbox_workspace > 0 {
            Some(
                "Há operações P1 pendentes na caixa de entrada desta bancada; aguarde a sincronização antes de assumir offline."
                    .into(),
            )
        } else {
            None
        };

        let pronto = motivo_bloqueio.is_none();
        let arquivos_baixando =
            calcular_arquivos_baixando_conversa(workspace_caminho, &ctx.conversa_uuid);

        Ok(PreChecagemAssumirUi {
            pronto,
            motivo_bloqueio,
            cli_ok: local.cli_ok,
            mcps_faltando: local.mcps_faltando,
            precisa_mapear_cwd: local.precisa_mapear_cwd,
            cwd_origem: local.cwd_origem,
            cwd_resolvido: local.cwd_resolvido.map(|p| p.to_string_lossy().to_string()),
            avisos_cross_os: local.avisos_cross_os,
            p1_em_dia,
            mandatario_device_id: ctx.mandatario_device_id,
            mandatario_nome: ctx.mandatario_nome,
            mandatario_online: ctx.mandatario_online,
            mandatario_geracao: ctx.mandatario_geracao,
            ultimo_os,
            os_atual,
            arquivos_baixando,
        })
    }

    /// Assume o Bastão da árvore de conversa neste dispositivo (Modo 1: transferência segura
    /// online com drenagem + fronteira P1; Modo 2: assunção offline validando `sync_inbox` vazio).
    pub async fn assumir_conversa_aqui(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
        cwd_local: Option<String>,
        forcar_parar: bool,
        forcar_offline: bool,
    ) -> ResRede<ResultadoAssumir> {
        self.assumir_conversa_aqui_com_opcoes(
            workspace_caminho,
            conversa_id,
            cwd_local,
            forcar_parar,
            forcar_offline,
            None,
        )
        .await
    }

    /// Variante testável de [`Self::assumir_conversa_aqui`] com override determinístico de CLI.
    pub async fn assumir_conversa_aqui_com_override(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
        cwd_local: Option<String>,
        forcar_parar: bool,
        cli_disponivel_override: Option<bool>,
    ) -> ResRede<ResultadoAssumir> {
        self.assumir_conversa_aqui_com_opcoes(
            workspace_caminho,
            conversa_id,
            cwd_local,
            forcar_parar,
            false,
            cli_disponivel_override,
        )
        .await
    }

    /// Variante completa de [`Self::assumir_conversa_aqui`] com `forcar_offline` e override de CLI.
    pub async fn assumir_conversa_aqui_com_opcoes(
        self: &Arc<Self>,
        workspace_caminho: &str,
        conversa_id: i64,
        cwd_local: Option<String>,
        forcar_parar: bool,
        forcar_offline: bool,
        cli_disponivel_override: Option<bool>,
    ) -> ResRede<ResultadoAssumir> {
        let g_ini = Arc::clone(self);
        let cam_ini = workspace_caminho.to_string();
        let ctx_ini = tokio::task::spawn_blocking(move || {
            g_ini.resolver_contexto_mandatario_sync(&cam_ini, conversa_id)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao consultar conversa: {e}")))??;

        let cwd_local_informado = cwd_local
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        // 1. Se `cwd_local` foi informado, valida que existe no disco (sem `create_dir_all` cego!)
        //    e grava atomicamente o mapeamento em `cfg.local.mapeamento_cwd`.
        if let Some(ref cwd_informado) = cwd_local_informado {
            if crate::conversa::cross_os::contem_path_traversal(cwd_informado) {
                return Err(ErroRede::Invalido(
                    "a pasta local informada não pode conter '..' (path traversal)".into(),
                ));
            }
            let p_dest = Path::new(cwd_informado);
            if !p_dest.is_dir() {
                return Err(ErroRede::Invalido(format!(
                    "a pasta local '{cwd_informado}' não existe ou não é um diretório"
                )));
            }
            if let Some(cwd_orig) = cwd_efetivo_ou_origem(&ctx_ini.linha, &ctx_ini.raiz) {
                let chave = crate::conversa::cross_os::normalizar_chave_cwd(&cwd_orig);
                let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                cfg.local
                    .mapeamento_cwd
                    .insert(chave, cwd_informado.clone());
                workspace::salvar_em(&self.caminho_config(), &cfg)
                    .map_err(|e| ErroRede::Io(e.to_string()))?;
            }
        }

        // 2. Pré-checagem obrigatória: bloqueia sem assumir se CLI/MCPs/cwd falharem.
        let g_pre = Arc::clone(self);
        let cam_pre = workspace_caminho.to_string();
        let pre = tokio::task::spawn_blocking(move || {
            g_pre.pre_checar_assumir_com_override(&cam_pre, conversa_id, cli_disponivel_override)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha na pré-checagem: {e}")))??;

        if !pre.cli_ok {
            return Err(ErroRede::Invalido(pre.motivo_bloqueio.unwrap_or_else(
                || "CLI do agente indisponível nesta máquina".into(),
            )));
        }
        if !pre.mcps_faltando.is_empty() {
            return Err(ErroRede::Invalido(format!(
                "faltam servidores MCP configurados nesta máquina: {}",
                pre.mcps_faltando.join(", ")
            )));
        }
        if pre.precisa_mapear_cwd {
            return Err(ErroRede::Invalido(pre.motivo_bloqueio.unwrap_or_else(
                || {
                    "a pasta de trabalho da conversa precisa ser mapeada localmente antes de assumir"
                        .into()
                },
            )));
        }

        let os_atual = os_normalizado().to_string();
        let ultimo_os_anterior = pre.ultimo_os.clone();
        let cwd_final_efetivo = cwd_local_informado.clone().or_else(|| pre.cwd_resolvido.clone());

        // Prioriza imediatamente em P0 os arquivos/anexos remotos da conversa sendo assumida
        // fora do worker async (M5).
        let g_p0 = Arc::clone(self);
        let bid_p0 = ctx_ini.workspace_id.clone();
        let cam_p0 = workspace_caminho.to_string();
        let cuuid_p0 = ctx_ini.conversa_uuid.clone();
        let arquivos_em_download_conv = tokio::task::spawn_blocking(move || {
            let prefixo_conv_p0 = format!("conversas/{cuuid_p0}");
            let _ = g_p0.enfileirar_pasta_p0(&bid_p0, &prefixo_conv_p0);
            listar_arquivos_em_download_conversa(&cam_p0, &cuuid_p0)
        })
        .await
        .unwrap_or_default();

        // A5: Finalização idempotente quando já é local (ex.: retomando após falha parcial pós-cessão
        // onde `conversas.cwd` ainda ficou `NULL`/vazio, ou quando `cwd_local` foi explicitamente informado).
        if ctx_ini.eh_local {
            let linha_sem_cwd = ctx_ini
                .linha
                .cwd
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
                || ctx_ini
                    .raiz
                    .cwd
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty();
            if linha_sem_cwd || cwd_local_informado.is_some() {
                let pasta_at = self.pasta_atelier.clone();
                let cam_loc = workspace_caminho.to_string();
                let raiz_id = ctx_ini.raiz_id;
                let local_dev = ctx_ini.local_device_id.clone();
                let os_loc = os_atual.clone();
                let cwd_res_loc = cwd_final_efetivo.clone();
                let forcar_sobreescrever_cwd = cwd_local_informado.is_some();
                let ger_loc = ctx_ini.mandatario_geracao;

                let afetados = tokio::task::spawn_blocking(move || -> ResRede<Vec<i64>> {
                    let dev = DeviceLocal::carregar_ou_criar_em(&pasta_at)
                        .map_err(|e| ErroRede::Io(e.to_string()))?;
                    let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&cam_loc), &dev)
                        .map_err(|e| ErroRede::Banco(e.to_string()))?;
                    let afetados = crate::conversa::banco::assumir_arvore_bastao(
                        &conn,
                        raiz_id,
                        &local_dev,
                        ger_loc,
                        &os_loc,
                        false,
                    )
                    .map_err(|e| ErroRede::Banco(e.to_string()))?;
                    for &cid in &afetados {
                        let _ = conn.execute(
                            "UPDATE conversas SET sessao = NULL, sessao_agente = NULL WHERE id = ?1",
                            [cid],
                        );
                        if let Some(ref cwd_val) = cwd_res_loc {
                            if forcar_sobreescrever_cwd {
                                let _ = conn.execute(
                                    "UPDATE conversas SET cwd = ?1 WHERE id = ?2",
                                    rusqlite::params![cwd_val, cid],
                                );
                            } else {
                                let _ = conn.execute(
                                    "UPDATE conversas SET cwd = ?1 WHERE id = ?2 AND (cwd IS NULL OR trim(cwd) = '')",
                                    rusqlite::params![cwd_val, cid],
                                );
                            }
                        }
                    }
                    Ok(afetados)
                })
                .await
                .map_err(|e| ErroRede::Io(format!("falha ao finalizar conversa local: {e}")))??;

                for &cid in &afetados {
                    crate::conversa::registrar_retomada_pendente(
                        workspace_caminho,
                        cid,
                        ultimo_os_anterior.clone(),
                        cwd_final_efetivo.clone(),
                        arquivos_em_download_conv.clone(),
                    );
                }
                crate::conversa::notificar_sync_aplicado(workspace_caminho, &afetados);
            }
            return Ok(ResultadoAssumir {
                modo: "local".into(),
                nova_geracao: ctx_ini.mandatario_geracao,
                avisos_cross_os: pre.avisos_cross_os,
                cwd_local: cwd_final_efetivo,
                aviso: None,
            });
        }

        // 3. Modo 1 (mandatário online): pede cessão segura do Bastão + espera fronteira P1.
        if ctx_ini.mandatario_online
            && let Some(par_pub) = ctx_ini.mandatario_pub
        {
            let req_uuid = Uuid::new_v4().to_string();
            let (tx_b, rx_b) = oneshot::channel();
            self.bastoes_pendentes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(req_uuid.clone(), (par_pub, tx_b));

            let envio = self
                .enviar_rpc_para_par(
                    &par_pub,
                    &MensagemRpc::ConversaBastaoPedir {
                        request_uuid: req_uuid.clone(),
                        workspace_id: ctx_ini.workspace_id.clone(),
                        conversa_uuid: ctx_ini.conversa_uuid.clone(),
                        forcar_parar,
                    },
                )
                .await;
            if let Err(e) = envio {
                self.bastoes_pendentes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_uuid);
                return Err(e);
            }

            let ceder = match tokio::time::timeout(Duration::from_secs(20), rx_b).await {
                Ok(Ok(resp)) => resp,
                Ok(Err(_)) => {
                    return Err(ErroRede::Transporte(
                        "conexão com o dispositivo mandatário foi encerrada durante a cessão do Bastão"
                            .into(),
                    ));
                }
                Err(_) => {
                    self.bastoes_pendentes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&req_uuid);
                    return Err(ErroRede::Timeout(
                        "tempo esgotado aguardando cessão do Bastão pelo mandatário (20s)".into(),
                    ));
                }
            };

            if !ceder.ok {
                return Err(ErroRede::Invalido(ceder.motivo.unwrap_or_else(|| {
                    "o dispositivo mandatário recusou ceder o Bastão".into()
                })));
            }

            // A5: Após `ceder.ok == true`, jamais devolve `Err` deixando a conversa no limbo sem `cwd`!
            // Se a fronteira P1 estourar o timeout, conclui a assunção local e devolve `aviso`.
            let aviso_fronteira = match self
                .aguardar_fronteira_p1_ate_seq(
                    &ctx_ini.workspace_id,
                    workspace_caminho,
                    par_pub,
                    &ctx_ini.mandatario_device_id,
                    ceder.ultimo_seq_p1,
                )
                .await
            {
                Ok(()) => None,
                Err(_) => Some(
                    "Bastão transferido, mas alguns eventos pendentes ainda estão sincronizando em segundo plano."
                        .into(),
                ),
            };

            let pasta_at = self.pasta_atelier.clone();
            let cam_ap = workspace_caminho.to_string();
            let raiz_id = ctx_ini.raiz_id;
            let local_dev = ctx_ini.local_device_id.clone();
            let os_ap = os_atual.clone();
            let ult_os_ap = ultimo_os_anterior.clone();
            let cwd_res_ap = cwd_final_efetivo.clone();
            let forcar_sobreescrever_cwd = cwd_local_informado.is_some();
            let geracao_cedida = ceder.nova_geracao;

            let (nova_geracao, afetados) = tokio::task::spawn_blocking(move || -> ResRede<(i64, Vec<i64>)> {
                let dev = DeviceLocal::carregar_ou_criar_em(&pasta_at)
                    .map_err(|e| ErroRede::Io(e.to_string()))?;
                let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&cam_ap), &dev)
                    .map_err(|e| ErroRede::Banco(e.to_string()))?;
                let ger_atual = crate::conversa::banco::ler(&conn, raiz_id)
                    .map(|l| l.mandatario_geracao)
                    .unwrap_or(0);
                let ger_final = geracao_cedida.max(ger_atual);
                let afetados = crate::conversa::banco::assumir_arvore_bastao(
                    &conn,
                    raiz_id,
                    &local_dev,
                    ger_final,
                    &os_ap,
                    false,
                )
                .map_err(|e| ErroRede::Banco(e.to_string()))?;
                for &cid in &afetados {
                    let _ = conn.execute(
                        "UPDATE conversas SET sessao = NULL, sessao_agente = NULL WHERE id = ?1",
                        [cid],
                    );
                    if let Some(ref cwd_loc) = cwd_res_ap {
                        if forcar_sobreescrever_cwd {
                            let _ = conn.execute(
                                "UPDATE conversas SET cwd = ?1 WHERE id = ?2",
                                rusqlite::params![cwd_loc, cid],
                            );
                        } else {
                            let _ = conn.execute(
                                "UPDATE conversas SET cwd = ?1 WHERE id = ?2 AND (cwd IS NULL OR trim(cwd) = '')",
                                rusqlite::params![cwd_loc, cid],
                            );
                        }
                    }
                }
                Ok((ger_final, afetados))
            })
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao assumir árvore localmente: {e}")))??;

            // os chamados do chat que esperavam na fila vão com o Bastão (e o agente daqui acorda)
            sync_chat::assumiu_bastao_async(
                workspace_caminho.to_string(),
                afetados.clone(),
                ctx_ini.local_device_id.clone(),
                nova_geracao,
                false,
            )
            .await;
            for &cid in &afetados {
                crate::conversa::registrar_retomada_pendente(
                    workspace_caminho,
                    cid,
                    ult_os_ap.clone(),
                    cwd_final_efetivo.clone(),
                    arquivos_em_download_conv.clone(),
                );
            }
            crate::conversa::notificar_sync_aplicado(workspace_caminho, &afetados);
            self.notificar_workspace_sujo(&ctx_ini.workspace_id);

            return Ok(ResultadoAssumir {
                modo: "online".into(),
                nova_geracao,
                avisos_cross_os: pre.avisos_cross_os,
                cwd_local: cwd_final_efetivo,
                aviso: aviso_fronteira,
            });
        }

        // M2: Se o mandatário esteve online há menos de `janela_graca_offline` e ainda não foi
        // confirmado offline via `par_offline`, evita divisão prematura do Bastão a menos que
        // `forcar_offline` seja passado explicitamente.
        let rede_local_ativa = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado == "ativa"
        };
        if !forcar_offline
            && rede_local_ativa
            && let Some(par_pub) = ctx_ini.mandatario_pub
        {
            let confirmado_off = self
                .pares_offline_confirmados
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&par_pub);
            let visto_recentemente = self
                .ultimo_contato_par
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&par_pub)
                .is_some_and(|t| t.elapsed() < self.janela_graca_offline);
            if !confirmado_off && visto_recentemente {
                return Err(ErroRede::Invalido(
                    "o dispositivo mandatário foi visto online recentemente e ainda não foi confirmado offline; aguarde a janela de graça ou use forcar_offline"
                        .into(),
                ));
            }
        }

        // 4. Modo 2 (mandatário offline / após heartbeat 15s): exige `sync_inbox` vazio e promove `geracao + 1`.
        let pasta_at = self.pasta_atelier.clone();
        let cam_off = workspace_caminho.to_string();
        let raiz_id = ctx_ini.raiz_id;
        let local_dev = ctx_ini.local_device_id.clone();
        let os_off = os_atual.clone();
        let ult_os_off = ultimo_os_anterior.clone();
        let cwd_res_off = cwd_final_efetivo.clone();
        let forcar_sobreescrever_cwd = cwd_local_informado.is_some();

        let (nova_geracao, afetados) = tokio::task::spawn_blocking(move || -> ResRede<(i64, Vec<i64>)> {
            let dev = DeviceLocal::carregar_ou_criar_em(&pasta_at)
                .map_err(|e| ErroRede::Io(e.to_string()))?;
            let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&cam_off), &dev)
                .map_err(|e| ErroRede::Banco(e.to_string()))?;
            let inbox: i64 = conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .map_err(|e| ErroRede::Banco(e.to_string()))?;
            if inbox > 0 {
                return Err(ErroRede::Invalido(
                    "há operações P1 pendentes na caixa de entrada desta bancada; aguarde a sincronização antes de assumir offline"
                        .into(),
                ));
            }
            let ger_atual = crate::conversa::banco::ler(&conn, raiz_id)
                .map_err(|e| ErroRede::Banco(e.to_string()))?
                .mandatario_geracao;
            let nova_geracao = ger_atual + 1;
            let afetados = crate::conversa::banco::assumir_arvore_bastao(
                &conn,
                raiz_id,
                &local_dev,
                nova_geracao,
                &os_off,
                true,
            )
            .map_err(|e| ErroRede::Banco(e.to_string()))?;
            for &cid in &afetados {
                let _ = conn.execute(
                    "UPDATE conversas SET sessao = NULL, sessao_agente = NULL WHERE id = ?1",
                    [cid],
                );
                if let Some(ref cwd_loc) = cwd_res_off {
                    if forcar_sobreescrever_cwd {
                        let _ = conn.execute(
                            "UPDATE conversas SET cwd = ?1 WHERE id = ?2",
                            rusqlite::params![cwd_loc, cid],
                        );
                    } else {
                        let _ = conn.execute(
                            "UPDATE conversas SET cwd = ?1 WHERE id = ?2 AND (cwd IS NULL OR trim(cwd) = '')",
                            rusqlite::params![cwd_loc, cid],
                        );
                    }
                }
            }
            Ok((nova_geracao, afetados))
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao assumir árvore offline: {e}")))??;

        // o dono anterior sumiu: o que ele lia volta para a fila, uma tentativa a mais
        sync_chat::assumiu_bastao_async(
            workspace_caminho.to_string(),
            afetados.clone(),
            ctx_ini.local_device_id.clone(),
            nova_geracao,
            true,
        )
        .await;
        for &cid in &afetados {
            crate::conversa::registrar_retomada_pendente(
                workspace_caminho,
                cid,
                ult_os_off.clone(),
                cwd_final_efetivo.clone(),
                arquivos_em_download_conv.clone(),
            );
        }
        crate::conversa::notificar_sync_aplicado(workspace_caminho, &afetados);
        self.notificar_workspace_sujo(&ctx_ini.workspace_id);

        Ok(ResultadoAssumir {
            modo: "offline".into(),
            nova_geracao,
            avisos_cross_os: pre.avisos_cross_os,
            cwd_local: cwd_final_efetivo,
            aviso: None,
        })
    }

    /// Liga ou desliga o modo somente leitura de um celular (`[local.companions_somente_leitura]`, estritamente local).
    /// Por padrão um celular com bancada autorizada escreve e aprova permissões; com `somente_leitura = true` ele só
    /// lê (a assinatura P-256 das permissões de comando, o kill-switch e a proibição de `K_cofre_sync`/`K_canal`
    /// seguem valendo em qualquer modo). Exige admin local e um `Companion` ativo. Devolve o valor gravado.
    pub async fn definir_companion_somente_leitura(&self, device_id: &str, somente_leitura: bool) -> ResRede<bool> {
        self.exigir_admin_local_async().await?;
        let alvo = device_id.trim();
        if alvo.is_empty() {
            return Err(ErroRede::Invalido("informe o dispositivo (celular) a alterar".into()));
        }
        let caminho = self.caminho_catalogo();
        let alvo_s = alvo.to_string();
        let reg = tokio::task::spawn_blocking(move || -> ResRede<RegistroDispositivo> {
            let cat = CatalogoDono::abrir(&caminho)?;
            let estado = cat.reconstruir_estado_atual()?;
            let reg = localizar_dispositivo(&estado, &alvo_s)?.clone();
            if reg.papel != PapelDispositivo::Companion {
                return Err(ErroRede::NaoAutorizado(format!(
                    "'{}' não é um celular (Companion): só o Companion tem modo somente leitura",
                    reg.nome
                )));
            }
            if reg.status != EstadoDispositivo::Ativo
                || estado.revogados.contains(&reg.device_pub)
                || cat.esta_suspenso(&reg.device_pub)?
            {
                return Err(ErroRede::DispositivoRevogado(format!(
                    "o celular '{}' não está ativo na rede (revogado, aposentado ou suspenso)",
                    reg.nome
                )));
            }
            Ok(reg)
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao ler o celular: {e}")))??;
        {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            let mudou = if somente_leitura {
                cfg.local.companions_somente_leitura.insert(reg.device_id.clone())
            } else {
                cfg.local.companions_somente_leitura.remove(&reg.device_id)
            };
            if mudou {
                workspace::salvar_em(&self.caminho_config(), &cfg).map_err(|e| ErroRede::Io(e.to_string()))?;
            }
        }
        // somente leitura não envia anexos: os envios pendentes desse celular caem já, conectado ou não
        if somente_leitura {
            self.companion.descartar_uploads_se(&reg.device_pub, &|_: &str| true);
        }
        // cada RPC relê `cfg.local` a cada pedido: vale já na próxima ação do celular, sem derrubar a conexão
        self.invalidar_cache_estado();
        self.emitir_tela(json!({
            "acao": "rede",
            "evento": "companion_somente_leitura",
            "device_id": reg.device_id,
            "somente_leitura": somente_leitura,
        }));
        Ok(somente_leitura)
    }

    /// Habilita ou desabilita o opt-in estritamente local (`[local.conversas_companion_permitidas]`)
    /// para interação remota do Companion nesta conversa (C2 — jamais sincronizado via P1).
    pub fn definir_companion_optin(
        &self,
        workspace_caminho: &str,
        conversa_id: i64,
        permitido: bool,
    ) -> ResRede<(String, bool)> {
        let dev = DeviceLocal::carregar_ou_criar_em(&self.pasta_atelier)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(workspace_caminho), &dev)
            .map_err(|e| ErroRede::Banco(e.to_string()))?;
        let conversa_uuid = crate::conversa::banco::uuid_da_conversa(&conn, conversa_id)
            .map_err(|e| ErroRede::Invalido(e.to_string()))?;
        let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
        if permitido {
            cfg.local
                .conversas_companion_permitidas
                .insert(conversa_uuid.clone());
        } else {
            cfg.local
                .conversas_companion_permitidas
                .remove(&conversa_uuid);
        }
        workspace::salvar_em(&self.caminho_config(), &cfg)
            .map_err(|e| ErroRede::Io(e.to_string()))?;
        Ok((conversa_uuid, permitido))
    }

    /// Envia Handoff de tela (apenas UUIDs — nunca geometria/monitor/zoom) para todos os pares
    /// `Par` online pelo `canal_urgente` (jamais envia para `Librarian`).
    pub async fn enviar_handoff(
        self: &Arc<Self>,
        workspace_caminho: &str,
        item_id: Option<i64>,
        conversa_id: Option<i64>,
    ) -> ResRede<HandoffTelaInfo> {
        let pasta_at = self.pasta_atelier.clone();
        let caminho_cat = self.caminho_catalogo();
        let cam = workspace_caminho.to_string();

        let (info, pares_autorizados_pub) = tokio::task::spawn_blocking(
            move || -> ResRede<(HandoffTelaInfo, HashSet<[u8; 32]>)> {
                let arq = workspace::banco_da(&cam);
                if !arq.exists() {
                    return Err(ErroRede::Invalido(format!(
                        "banco da bancada não encontrado em '{cam}'"
                    )));
                }
                let dev = DeviceLocal::carregar_ou_criar_em(&pasta_at)
                    .map_err(|e| ErroRede::Io(e.to_string()))?;
                let conn = Connection::open_with_flags(
                    &arq,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(|e| ErroRede::Banco(e.to_string()))?;

                let workspace_id: String = conn
                    .query_row(
                        "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
                        [],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| ErroRede::Banco(e.to_string()))?
                    .filter(|s: &String| !s.trim().is_empty())
                    .ok_or_else(|| {
                        ErroRede::Invalido("workspace sem bancada_id configurado para handoff".into())
                    })?;

                let item_uuid = match item_id {
                    Some(id) => {
                        let u: Option<String> = conn
                            .query_row("SELECT uuid FROM itens WHERE id = ?1", [id], |r| r.get(0))
                            .optional()
                            .map_err(|e| ErroRede::Banco(e.to_string()))?
                            .filter(|s: &String| !s.trim().is_empty());
                        if u.is_none() {
                            return Err(ErroRede::Invalido(format!(
                                "documento {id} não encontrado na bancada"
                            )));
                        }
                        u
                    }
                    None => None,
                };

                let conversa_uuid = match conversa_id {
                    Some(id) => {
                        let u = crate::conversa::banco::uuid_da_conversa(&conn, id)
                            .map_err(|e| ErroRede::Invalido(e.to_string()))?;
                        Some(u)
                    }
                    None => None,
                };

                let mut pares_pub = HashSet::new();
                if caminho_cat.exists()
                    && let Ok(cat) = CatalogoDono::abrir(&caminho_cat)
                    && let Ok(estado) = cat.reconstruir_estado_atual()
                {
                    for (pk, reg) in &estado.dispositivos {
                        if reg.status == EstadoDispositivo::Ativo
                            && reg.papel == PapelDispositivo::Par
                            && reg.device_id != dev.device_id
                        {
                            pares_pub.insert(*pk);
                        }
                    }
                }

                let info = HandoffTelaInfo {
                    workspace_id,
                    item_uuid,
                    conversa_uuid,
                    device_id: dev.device_id,
                    device_nome: dev.nome,
                    atualizado_em: crate::db::agora(),
                };
                Ok((info, pares_pub))
            },
        )
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao montar handoff: {e}")))??;

        let msg = MensagemRpc::HandoffTela {
            workspace_id: info.workspace_id.clone(),
            item_uuid: info.item_uuid.clone(),
            conversa_uuid: info.conversa_uuid.clone(),
            device_id: info.device_id.clone(),
            device_nome: info.device_nome.clone(),
            atualizado_em: info.atualizado_em.clone(),
        };

        for (par_pub, tx) in self.listar_canais_urgentes_normais() {
            if pares_autorizados_pub.contains(&par_pub)
                && let Ok(bytes) = serde_json::to_vec(&msg)
            {
                let _ = tx.send(bytes).await;
            }
        }

        Ok(info)
    }

    /// Resolve um Handoff de tela recebido por UUIDs para os IDs locais desta máquina
    /// (sem jamais tocar em geometria de janela, monitor ou zoom).
    pub fn resolver_handoff(
        &self,
        workspace_id: &str,
        item_uuid: Option<&str>,
        conversa_uuid: Option<&str>,
    ) -> ResRede<HandoffResolvidoUi> {
        let bid = workspace_id.trim();
        if bid.is_empty() {
            return Err(ErroRede::Invalido("bancada_id vazio para resolver handoff".into()));
        }
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        let workspace_local = workspaces_cfg
            .into_iter()
            .find(|b| ler_workspace_id_existente(&b.caminho).as_deref() == Some(bid))
            .ok_or_else(|| {
                ErroRede::Invalido(format!(
                    "bancada '{bid}' não encontrada neste computador"
                ))
            })?;

        let arq = workspace::banco_da(&workspace_local.caminho);
        let conn = Connection::open_with_flags(
            &arq,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| ErroRede::Banco(e.to_string()))?;

        let item_id = match item_uuid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => conn
                .query_row("SELECT id FROM itens WHERE uuid = ?1", [u], |r| r.get(0))
                .optional()
                .map_err(|e| ErroRede::Banco(e.to_string()))?,
            None => None,
        };

        let conversa_id = match conversa_uuid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => crate::conversa::banco::conversa_id_por_uuid(&conn, u)
                .map_err(|e| ErroRede::Banco(e.to_string()))?,
            None => None,
        };

        Ok(HandoffResolvidoUi {
            workspace_caminho: workspace_local.caminho,
            workspace_nome: workspace_local.nome,
            item_id,
            conversa_id,
        })
    }

    pub(super) fn localizar_caminho_workspace_por_id(&self, workspace_id: &str) -> Option<String> {
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        for b in workspaces_cfg {
            if ler_workspace_id_existente(&b.caminho).as_deref() == Some(workspace_id) {
                return Some(b.caminho);
            }
        }
        None
    }

    fn nome_workspace_por_id(&self, workspace_id: &str) -> Option<String> {
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        for b in workspaces_cfg {
            if ler_workspace_id_existente(&b.caminho).as_deref() == Some(workspace_id) {
                return Some(b.nome);
            }
        }
        None
    }

    /// Resolve `bancada_chave_ou_id` (aceita `bancada_id` UUID, caminho local ou nome no `config.toml`)
    /// para `(bancada_id, caminho_local, nome)`.
    pub(super) fn resolver_workspace_por_chave_ou_id(
        &self,
        workspace_chave_ou_id: &str,
    ) -> Option<(String, String, String)> {
        let alvo = workspace_chave_ou_id.trim();
        if alvo.is_empty() {
            return None;
        }
        let alvo_norm = alvo.to_lowercase().replace('\\', "/");
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        for b in workspaces_cfg {
            let bid = ler_workspace_id_existente(&b.caminho).unwrap_or_default();
            let cam_norm = b.caminho.to_lowercase().replace('\\', "/");
            if (!bid.is_empty() && bid == alvo)
                || cam_norm == alvo_norm
                || b.nome.eq_ignore_ascii_case(alvo)
            {
                if !bid.is_empty() {
                    return Some((bid, b.caminho, b.nome));
                }
            }
        }
        None
    }

    // ---------- Subsistema de Carga (P0/P2, Staging, Hidratação sob demanda — Fatia 5, §7) ----------

    /// Reconcilia e enfileira em P2 todos os arquivos `remoto`/`baixando` de uma bancada
    /// (exceto `aposentados/*.zip`), reaproveitando eventual staging persistido e coletando
    /// diretórios de staging órfãos fora de `fila_carga.lock()` (M5).
    pub fn enfileirar_p2_pendentes_workspace(&self, workspace_id: &str) -> ResRede<usize> {
        let Some((bid, caminho, nome)) = self.resolver_workspace_por_chave_ou_id(workspace_id) else {
            return Ok(0);
        };
        if !self.workspace_habilitado_localmente(&bid) {
            return Ok(0);
        }
        let arq_db = workspace::banco_da(&caminho);
        if !arq_db.exists() {
            return Ok(0);
        }
        let conn = Connection::open_with_flags(
            &arq_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| ErroRede::Banco(e.to_string()))?;
        let ativos = sync_arquivos::listar_ativos_sob_prefixo(&conn, "")?;

        // Coleta de lixo de staging órfão para esta bancada: remove versões `<sha256_antigo>`,
        // UUIDs já locais ou apagados no banco, e staging desconhecido com mais de 24h
        // (preserva staging recente cujo manifesto P1 ainda está chegando na reconexão).
        let pendentes_uuid_sha: HashMap<String, String> = ativos
            .iter()
            .filter(|a| a.estado_local != "local")
            .map(|a| (a.arquivo_uuid.clone(), a.sha256_total.to_ascii_lowercase()))
            .collect();
        let mut concluidos_ou_apagados: HashSet<String> = ativos
            .iter()
            .filter(|a| a.estado_local == "local")
            .map(|a| a.arquivo_uuid.clone())
            .collect();
        if let Ok(mut st_apag) =
            conn.prepare("SELECT arquivo_uuid FROM sync_arquivos WHERE apagado_em IS NOT NULL")
            && let Ok(rows) = st_apag.query_map([], |r| r.get::<_, String>(0))
        {
            for u in rows.flatten() {
                concluidos_ou_apagados.insert(u);
            }
        }
        limpar_staging_orfao_workspace(
            &self.pasta_atelier,
            &bid,
            &pendentes_uuid_sha,
            &concluidos_ou_apagados,
            24 * 3600,
        );

        // M5: Leitura de `meta.json` e limpeza de versões obsoletas acontecem FORA de `fila_carga.lock()`.
        let mut preparados = Vec::new();
        let mut total = 0usize;
        for a in ativos {
            // arquivo de terceiro retido na quarentena: os bytes estão fora da bancada e não voltam a baixar
            if a.estado_local == "local"
                || a.estado_local == sync_arquivos::ESTADO_QUARENTENA
                || sync_arquivos::eh_arquivo_aposentado_zip(&a.caminho_relativo)
            {
                continue;
            }
            let promovido = self
                .fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .promover_se_mesma_versao(&bid, &nome, &a, PrioridadeCarga::P2);
            if promovido {
                total += 1;
                continue;
            }
            let meta = carregar_ou_inicializar_staging(&self.pasta_atelier, &bid, &a)?;
            preparados.push((a, meta));
        }

        if !preparados.is_empty() {
            let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
            for (a, meta) in preparados {
                if fila.enfileirar_com_meta(&bid, &nome, &a, PrioridadeCarga::P2, meta) {
                    total += 1;
                }
            }
        }
        if total > 0 {
            self.carga_acordar.notify_one();
        }
        Ok(total)
    }

    /// Reconcilia arquivos P2 pendentes em todas as bancadas sincronizáveis locais.
    pub(super) fn enfileirar_p2_pendentes_todos_workspaces(&self) -> usize {
        let workspaces_cfg = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.workspaces.clone()
        };
        let mut total = 0usize;
        for b in workspaces_cfg {
            if let Some(bid) = ler_workspace_id_existente(&b.caminho)
                && self.workspace_habilitado_localmente(&bid)
                && let Ok(n) = self.enfileirar_p2_pendentes_workspace(&bid)
            {
                total += n;
            }
        }
        total
    }

    /// Enfileira (ou promove de P2 para P0 sem perder staging) um arquivo para hidratação imediata
    /// (§7.1–7.2). Aceita inclusive `aposentados/*.zip`.
    pub fn enfileirar_hidratacao_p0(
        &self,
        workspace_chave_ou_id: &str,
        caminho_relativo: &str,
    ) -> ResRede<EstadoHidratacao> {
        let Some((workspace_id, caminho_workspace, nome_workspace)) =
            self.resolver_workspace_por_chave_ou_id(workspace_chave_ou_id)
        else {
            return Ok(EstadoHidratacao::NaoEncontrado);
        };
        if !self.workspace_habilitado_localmente(&workspace_id) {
            return Ok(EstadoHidratacao::NaoEncontrado);
        }
        let rel_norm = caminho_relativo
            .trim()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_string();
        sync_arquivos::validar_caminho_relativo_arquivo(&rel_norm).map_err(ErroRede::Invalido)?;

        let arq_db = workspace::banco_da(&caminho_workspace);
        if !arq_db.exists() {
            return Ok(EstadoHidratacao::NaoEncontrado);
        }
        let conn = Connection::open_with_flags(
            &arq_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| ErroRede::Banco(e.to_string()))?;

        let Some(arq) = sync_arquivos::buscar_ativo_por_caminho(&conn, &rel_norm)? else {
            return Ok(EstadoHidratacao::NaoEncontrado);
        };

        if arq.estado_local == "local" {
            let em_disco = sync_arquivos::caminho_longo_disco(
                &Path::new(&caminho_workspace)
                    .join(arq.caminho_disco_rel().replace('/', std::path::MAIN_SEPARATOR_STR)),
            );
            if std::fs::symlink_metadata(&em_disco)
                .ok()
                .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
            {
                return Ok(EstadoHidratacao::JaLocal);
            }
        }

        // M5: Fast-path em RAM sob o lock; se precisar ler/inicializar staging, faz FORA do lock!
        let promovido_prog = {
            let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
            if fila.promover_se_mesma_versao(&workspace_id, &nome_workspace, &arq, PrioridadeCarga::P0)
            {
                Some(
                    fila.progresso_tarefa(&workspace_id, &arq.arquivo_uuid)
                        .map(|(b, _, p)| (b, p))
                        .unwrap_or((0, 0)),
                )
            } else {
                None
            }
        };
        let (bytes_baixados, progresso_pct) = match promovido_prog {
            Some(prog) => prog,
            None => {
                let meta =
                    carregar_ou_inicializar_staging(&self.pasta_atelier, &workspace_id, &arq)?;
                let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
                fila.enfileirar_com_meta(
                    &workspace_id,
                    &nome_workspace,
                    &arq,
                    PrioridadeCarga::P0,
                    meta,
                );
                fila.progresso_tarefa(&workspace_id, &arq.arquivo_uuid)
                    .map(|(b, _, p)| (b, p))
                    .unwrap_or((0, 0))
            }
        };
        self.carga_acordar.notify_one();

        let par_online = self.tem_par_online_para_carga();
        Ok(EstadoHidratacao::EmAndamento {
            workspace_id,
            arquivo_uuid: arq.arquivo_uuid,
            tamanho_bytes: arq.tamanho_bytes,
            bytes_baixados,
            progresso_pct,
            par_online,
        })
    }

    /// Aguarda até `timeout` pela conclusão da hidratação P0 de `(bancada_id, arquivo_uuid)`,
    /// acordando imediatamente via [`Notify`] assim que o arquivo for finalizado em disco.
    pub async fn aguardar_hidratacao_p0(
        &self,
        workspace_id: &str,
        arquivo_uuid: &str,
        timeout: Duration,
    ) -> ResRede<bool> {
        let Some((bid, caminho_workspace, _)) = self.resolver_workspace_por_chave_ou_id(workspace_id)
        else {
            return Ok(false);
        };
        let deadline = Instant::now() + timeout;
        self.carga_acordar.notify_one();

        loop {
            // Registra o `notified()` ANTES de consultar o banco para eliminar qualquer lost wakeup.
            let notified = self.hidratacao_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let cam_check = caminho_workspace.clone();
            let uuid_check = arquivo_uuid.to_string();
            let estado = tokio::task::spawn_blocking(move || -> ResRede<Option<String>> {
                let arq_db = workspace::banco_da(&cam_check);
                if !arq_db.exists() {
                    return Ok(None);
                }
                let conn = Connection::open_with_flags(
                    &arq_db,
                    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(|e| ErroRede::Banco(e.to_string()))?;
                let Some(arq) = sync_arquivos::buscar_por_uuid(&conn, &uuid_check)? else {
                    return Ok(None);
                };
                if arq.apagado_em.is_some() {
                    return Ok(None);
                }
                Ok(Some(arq.estado_local))
            })
            .await
            .map_err(|e| ErroRede::Io(format!("falha ao verificar estado de hidratação: {e}")))??;

            match estado.as_deref() {
                Some("local") => return Ok(true),
                None => return Ok(false),
                Some(_) => {}
            }

            // Garante que uma tarefa já presente em `fila_carga` continue sendo bombeada.
            let na_fila = self
                .fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contem(&bid, arquivo_uuid);
            if na_fila {
                self.carga_acordar.notify_one();
            }

            let agora = Instant::now();
            if agora >= deadline {
                return Ok(false);
            }
            let restante = deadline.saturating_duration_since(agora);
            if tokio::time::timeout(restante, notified).await.is_err() {
                // Última checagem pós-timeout
                let cam_fim = caminho_workspace.clone();
                let uuid_fim = arquivo_uuid.to_string();
                let pronto = tokio::task::spawn_blocking(move || {
                    let conn = Connection::open_with_flags(
                        workspace::banco_da(&cam_fim),
                        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )
                    .ok()?;
                    let arq = sync_arquivos::buscar_por_uuid(&conn, &uuid_fim).ok()??;
                    Some(arq.apagado_em.is_none() && arq.estado_local == "local")
                })
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                return Ok(pronto);
            }
        }
    }

    /// Promove em **P0** todos os arquivos remotos/baixando sob `prefixo_rel` dentro de uma bancada
    /// (útil para workspace aberto, conversa aberta e `Assumir aqui`).
    pub fn enfileirar_pasta_p0(
        &self,
        workspace_chave_ou_id: &str,
        prefixo_rel: &str,
    ) -> ResRede<usize> {
        let Some((workspace_id, caminho_workspace, nome_workspace)) =
            self.resolver_workspace_por_chave_ou_id(workspace_chave_ou_id)
        else {
            return Ok(0);
        };
        if !self.workspace_habilitado_localmente(&workspace_id) {
            return Ok(0);
        }
        let arq_db = workspace::banco_da(&caminho_workspace);
        if !arq_db.exists() {
            return Ok(0);
        }
        let conn = Connection::open_with_flags(
            &arq_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| ErroRede::Banco(e.to_string()))?;

        let pref_limpo = prefixo_rel.replace('\\', "/");
        let pref_limpo = pref_limpo.trim_matches('/');
        let incluir_aposentados = pref_limpo.eq_ignore_ascii_case("aposentados")
            || pref_limpo.to_ascii_lowercase().starts_with("aposentados/");

        let ativos = sync_arquivos::listar_ativos_sob_prefixo(&conn, pref_limpo)?;
        let mut total = 0usize;
        let mut preparados = Vec::new();
        // M5: Prepara staging (`meta.json`) FORA de `fila_carga.lock()`.
        for a in ativos {
            if a.estado_local == "local" {
                continue;
            }
            if !incluir_aposentados && sync_arquivos::eh_arquivo_aposentado_zip(&a.caminho_relativo)
            {
                continue;
            }
            let promovido = self
                .fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .promover_se_mesma_versao(&workspace_id, &nome_workspace, &a, PrioridadeCarga::P0);
            if promovido {
                total += 1;
                continue;
            }
            let meta = carregar_ou_inicializar_staging(&self.pasta_atelier, &workspace_id, &a)?;
            preparados.push((a, meta));
        }
        if !preparados.is_empty() {
            let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
            for (a, meta) in preparados {
                if fila.enfileirar_com_meta(
                    &workspace_id,
                    &nome_workspace,
                    &a,
                    PrioridadeCarga::P0,
                    meta,
                ) {
                    total += 1;
                }
            }
        }
        if total > 0 {
            self.carga_acordar.notify_one();
        }
        Ok(total)
    }

    fn tem_par_online_para_carga(&self) -> bool {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        mapa.values()
            .any(|lista| lista.iter().any(|c| !c.somente_renovacao))
    }

    fn listar_canais_carga_normais(&self) -> Vec<([u8; 32], mpsc::Sender<Vec<u8>>)> {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        let mut candidatos: Vec<FonteSync> = Vec::new();
        let mut senders: HashMap<[u8; 32], mpsc::Sender<Vec<u8>>> = HashMap::new();

        for (&pk, lista) in mapa.iter() {
            let Some(c) = lista
                .iter()
                .find(|c| c.canal == CanalTransporte::Carga && !c.somente_renovacao)
            else {
                continue;
            };
            let rota_lan = c.rota == "lan";
            let rtt_ms = if rota_lan { 1 } else { 20 };
            senders.insert(pk, c.tx_enviar.clone());
            candidatos.push(FonteSync {
                device_pub: pk,
                papel: c.papel,
                rota_lan,
                rtt_ms,
            });
        }

        ordenar_fontes_sync(&candidatos)
            .into_iter()
            .filter_map(|f| senders.remove(&f.device_pub).map(|tx| (f.device_pub, tx)))
            .collect()
    }

    fn disparar_abertura_canal_carga_se_necessario(
        self: &Arc<Self>,
        par_pub: [u8; 32],
        endereco: SocketAddr,
    ) {
        let rede_ativa = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            cfg.preferencias.rede.estado == "ativa"
        };
        if !rede_ativa {
            return;
        }
        let ja_tem_carga = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.get(&par_pub).is_some_and(|lista| {
                lista
                    .iter()
                    .any(|c| c.canal == CanalTransporte::Carga && !c.somente_renovacao)
            })
        };
        if ja_tem_carga {
            return;
        }
        {
            let mut conectando = self
                .canais_carga_conectando
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !conectando.insert(par_pub) {
                return;
            }
        }

        let hs_id = self.prox_hs_id.fetch_add(1, Ordering::Relaxed);
        let g = Arc::clone(self);
        let g_limpar = Arc::clone(self);
        let handle = tokio::spawn(async move {
            if let Ok(conn) = g.conectar_par(endereco, CanalTransporte::Carga).await {
                if !conn.somente_renovacao {
                    let ainda_ativa = {
                        let cfg = g.cfg.read().unwrap_or_else(|e| e.into_inner());
                        cfg.preferencias.rede.estado == "ativa"
                    };
                    if ainda_ativa {
                        Arc::clone(&g).registrar_e_servir_conexao_stream(conn, endereco, true);
                    }
                }
            }
            g_limpar
                .canais_carga_conectando
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&par_pub);
            g_limpar
                .tarefas_handshake
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&hs_id);
        });
        self.tarefas_handshake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hs_id, handle.abort_handle());
    }

    fn garantir_canais_carga_para_pares_online(self: &Arc<Self>) {
        let pares_sem_carga: Vec<[u8; 32]> = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.iter()
                .filter_map(|(&pk, lista)| {
                    let tem_urgente = lista
                        .iter()
                        .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao);
                    let tem_carga = lista
                        .iter()
                        .any(|c| c.canal == CanalTransporte::Carga && !c.somente_renovacao);
                    (tem_urgente && !tem_carga).then_some(pk)
                })
                .collect()
        };
        if pares_sem_carga.is_empty() {
            return;
        }
        let enderecos_mem = self
            .enderecos_escuta_par
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for pk in pares_sem_carga {
            if let Some(&addr) = enderecos_mem.get(&pk) {
                self.disparar_abertura_canal_carga_se_necessario(pk, addr);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emitir_progresso_arquivo_throttled(
        &self,
        workspace_id: &str,
        arquivo_uuid: &str,
        caminho_relativo: &str,
        bytes_baixados: u64,
        tamanho_bytes: u64,
        progresso_pct: u8,
        direcao: &'static str,
    ) {
        let chave = (workspace_id.to_string(), arquivo_uuid.to_string(), direcao);
        let agora = Instant::now();
        let deve_emitir = {
            let mut mapa = self
                .ultimo_ws_progresso_arquivo
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if progresso_pct >= 100 {
                // 100% nunca é engolido pelo throttle e libera a entrada (sem vazar no mapa).
                mapa.remove(&chave);
                true
            } else {
                match mapa.get(&chave) {
                Some(&prev) if agora.saturating_duration_since(prev) < Duration::from_millis(250) => {
                    false
                }
                _ => {
                    inserir_throttle_com_teto(
                        &mut mapa,
                        chave,
                        agora,
                        TETO_MAPA_WS_PROGRESSO,
                        TTL_MAPA_WS_THROTTLE,
                    );
                    true
                }
            }
            }
        };
        if deve_emitir {
            self.emitir_tela(json!({
                "acao": "rede",
                "evento": "arquivo_progresso",
                "bancada_id": workspace_id,
                "arquivo_uuid": arquivo_uuid,
                "caminho_relativo": caminho_relativo,
                "bytes_baixados": bytes_baixados,
                "tamanho_bytes": tamanho_bytes,
                "progresso_pct": progresso_pct,
                "direcao": direcao,
            }));
        }
    }

    /// Atende `MensagemCarga::ChunkPedido` no lado servidor validando par ativo/autorizado para a bancada.
    #[allow(clippy::type_complexity)]
    fn tratar_chunk_pedido_sync(
        &self,
        par_pub: [u8; 32],
        pedido: MensagemCarga,
    ) -> ResRede<(
        MensagemCarga,
        Option<(String, String, String, String, u64, u64)>,
    )> {
        let MensagemCarga::ChunkPedido {
            pedido_id,
            ref workspace_id,
            ref arquivo_uuid,
            ref caminho_relativo,
            ref sha256_total,
            indice_chunk,
            chave_versao,
        } = pedido
        else {
            return Err(ErroRede::FormatoInvalido(
                "esperado ChunkPedido em tratar_chunk_pedido_sync".into(),
            ));
        };

        // M6: Consulta snapshot em RAM (zero abertura de `catalogo_dono.db`, zero flood no
        // chaveiro do SO a cada chunk de 512 KiB; invalidado imediatamente em toda mutação).
        let cache = self.obter_cache_seguranca_carga()?;
        if cache.suspensos.contains(&par_pub) {
            return Err(ErroRede::ConflitoLog(
                "dispositivo suspenso não pode requisitar chunks".into(),
            ));
        }
        if cache.estado_confianca.revogados.contains(&par_pub) {
            return Err(ErroRede::DispositivoRevogado(
                "dispositivo está revogado no log".into(),
            ));
        }
        let autorizado_workspace = cache
            .workspaces_autorizados
            .get(&par_pub)
            .is_some_and(|set| set.contains(workspace_id));
        if !autorizado_workspace {
            return Ok((
                MensagemCarga::ChunkResposta {
                    pedido_id,
                    workspace_id: workspace_id.clone(),
                    arquivo_uuid: arquivo_uuid.clone(),
                    sha256_total: sha256_total.clone(),
                    indice_chunk,
                    total_chunks: 0,
                    tamanho_original: 0,
                    hash_chunk_blake3: [0u8; 32],
                    dados_cifrados: Vec::new(),
                    erro: Some("nao_autorizado".into()),
                },
                None,
            ));
        }

        let chave_resolvida = if chave_versao > 0 {
            cache
                .anel
                .k_workspace_versao(workspace_id, chave_versao)
                .map(|k| (chave_versao, ChaveSimetrica::de_bytes(*k)))
                .or_else(|| {
                    cache
                        .anel
                        .k_workspace
                        .get(workspace_id)
                        .and_then(|m| m.iter().next_back())
                        .map(|(&v, &k)| (v, ChaveSimetrica::de_bytes(k)))
                })
        } else {
            cache
                .anel
                .k_workspace
                .get(workspace_id)
                .and_then(|m| m.iter().next_back())
                .map(|(&v, &k)| (v, ChaveSimetrica::de_bytes(k)))
        };

        let Some((versao_efetiva, k_workspace)) = chave_resolvida else {
            return Ok((
                MensagemCarga::ChunkResposta {
                    pedido_id,
                    workspace_id: workspace_id.clone(),
                    arquivo_uuid: arquivo_uuid.clone(),
                    sha256_total: sha256_total.clone(),
                    indice_chunk,
                    total_chunks: 0,
                    tamanho_original: 0,
                    hash_chunk_blake3: [0u8; 32],
                    dados_cifrados: Vec::new(),
                    erro: Some("chave_indisponivel".into()),
                },
                None,
            ));
        };

        if !self.workspace_habilitado_localmente(workspace_id) {
            return Ok((
                MensagemCarga::ChunkResposta {
                    pedido_id,
                    workspace_id: workspace_id.clone(),
                    arquivo_uuid: arquivo_uuid.clone(),
                    sha256_total: sha256_total.clone(),
                    indice_chunk,
                    total_chunks: 0,
                    tamanho_original: 0,
                    hash_chunk_blake3: [0u8; 32],
                    dados_cifrados: Vec::new(),
                    erro: Some("bancada_ausente".into()),
                },
                None,
            ));
        }

        let Some((_, caminho_workspace, nome_workspace)) =
            self.resolver_workspace_por_chave_ou_id(workspace_id)
        else {
            return Ok((
                MensagemCarga::ChunkResposta {
                    pedido_id,
                    workspace_id: workspace_id.clone(),
                    arquivo_uuid: arquivo_uuid.clone(),
                    sha256_total: sha256_total.clone(),
                    indice_chunk,
                    total_chunks: 0,
                    tamanho_original: 0,
                    hash_chunk_blake3: [0u8; 32],
                    dados_cifrados: Vec::new(),
                    erro: Some("bancada_ausente".into()),
                },
                None,
            ));
        };

        let arq_db = workspace::banco_da(&caminho_workspace);
        let conn = Connection::open_with_flags(
            &arq_db,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| ErroRede::Banco(e.to_string()))?;

        let tamanho_total_arq = sync_arquivos::buscar_por_uuid(&conn, arquivo_uuid)?
            .map(|a| a.tamanho_bytes)
            .unwrap_or(0);

        let pedido_efetivo = MensagemCarga::ChunkPedido {
            pedido_id,
            workspace_id: workspace_id.clone(),
            arquivo_uuid: arquivo_uuid.clone(),
            caminho_relativo: caminho_relativo.clone(),
            sha256_total: sha256_total.clone(),
            indice_chunk,
            chave_versao: versao_efetiva,
        };

        let resp = ler_chunk_local_para_envio(
            Path::new(&caminho_workspace),
            &conn,
            &pedido_efetivo,
            &k_workspace,
        )?;

        let upload_info = match &resp {
            MensagemCarga::ChunkResposta {
                tamanho_original,
                erro: None,
                ..
            } => Some((
                workspace_id.clone(),
                nome_workspace,
                arquivo_uuid.clone(),
                caminho_relativo.clone(),
                *tamanho_original as u64,
                tamanho_total_arq,
            )),
            _ => None,
        };

        Ok((resp, upload_info))
    }

    async fn tratar_chunk_resposta(self: &Arc<Self>, par_pub: [u8; 32], resp: MensagemCarga) {
        let MensagemCarga::ChunkResposta {
            pedido_id,
            workspace_id,
            arquivo_uuid,
            sha256_total,
            indice_chunk,
            tamanho_original,
            hash_chunk_blake3,
            dados_cifrados,
            erro,
            ..
        } = resp
        else {
            return;
        };

        let pedido_info = {
            let fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
            fila.consultar_pedido_em_voo(&par_pub, pedido_id)
        };
        let Some(info) = pedido_info else {
            return;
        };

        if let Some(err_str) = erro {
            // Só marca o par como `sem_arquivo` para erros definitivos; em erros transitórios
            // (ex.: chave ainda sincronizando, I/O momentâneo) libera para retentativa sem travar P0.
            let marcar_par = matches!(
                err_str.as_str(),
                "nao_encontrado"
                    | "manifesto_desatualizado"
                    | "arquivo_ignorado"
                    | "arquivo_nao_local"
                    | "nao_autorizado"
                    | "bancada_ausente"
                    | "caminho_invalido"
                    | "indice_chunk_invalido"
            )
            .then_some(par_pub);
            self.fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .liberar_pedido_em_voo(pedido_id, marcar_par);
            if err_str == "manifesto_desatualizado" {
                self.notificar_watermarks_workspace(&info.workspace_id);
            }
            return;
        }

        if workspace_id != info.workspace_id
            || arquivo_uuid != info.arquivo_uuid
            || !sha256_total.eq_ignore_ascii_case(&info.sha256_total)
            || indice_chunk != info.indice_chunk
        {
            self.fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .liberar_pedido_em_voo(pedido_id, None);
            return;
        }

        let g_dec = Arc::clone(self);
        let info_c = info.clone();
        let res_grav = tokio::task::spawn_blocking(move || -> ResRede<(u32, bool, usize)> {
            // M6: Usa o anel em cache em RAM (sem abrir catálogo nem consultar o chaveiro do SO por chunk).
            let cache = g_dec.obter_cache_seguranca_carga()?;
            let k_versoes: BTreeMap<u32, ChaveSimetrica> = cache
                .anel
                .k_workspace
                .get(&info_c.workspace_id)
                .map(|m| {
                    m.iter()
                        .map(|(&v, &k)| (v, ChaveSimetrica::de_bytes(k)))
                        .collect()
                })
                .unwrap_or_default();

            let dados = abrir_e_validar_chunk_carga(
                &info_c.workspace_id,
                &info_c.arquivo_uuid,
                info_c.indice_chunk,
                tamanho_original,
                &hash_chunk_blake3,
                &dados_cifrados,
                |v| k_versoes.get(&v),
                &info_c.blake3_esperado,
            )?;

            let (ok_count, completo) = gravar_chunk_staging(
                &g_dec.pasta_atelier,
                &info_c.workspace_id,
                &info_c.arquivo_uuid,
                &info_c.caminho_relativo,
                &info_c.sha256_total,
                info_c.tamanho_bytes,
                info_c.total_chunks,
                info_c.indice_chunk,
                &dados,
            )?;

            if let Some(caminho_workspace) =
                g_dec.localizar_caminho_workspace_por_id(&info_c.workspace_id)
            {
                let dev = DeviceLocal::carregar_ou_criar_em(&g_dec.pasta_atelier)
                    .map_err(|e| ErroRede::Io(e.to_string()))?;
                let conn =
                    crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho_workspace), &dev)?;
                sync_arquivos::atualizar_estado_local(
                    &conn,
                    &info_c.arquivo_uuid,
                    "baixando",
                    ok_count,
                    None,
                )?;
            }

            Ok((ok_count, completo, dados.len()))
        })
        .await;

        let Ok(Ok((_ok_count, completo_staging, bytes_chunk))) = res_grav else {
            // Erro de decifragem ou I/O transitório: recoloca o chunk na fila sem marcar
            // o par como `sem_arquivo`, evitando travar P0 quando há apenas 1 par online!
            self.fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .liberar_pedido_em_voo(pedido_id, None);
            return;
        };

        let status_fila = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .marcar_chunk_concluido(pedido_id, bytes_chunk as u64);

        let (bytes_baixados, tamanho_bytes, progresso_pct, completo_fila) = match status_fila {
            Some((_, b, t, p, c)) => (b, t, p, c),
            None => (0, info.tamanho_bytes, 0, completo_staging),
        };

        if completo_staging || completo_fila {
            // A1: Reserva exclusiva sob o mutex da fila — impede dupla finalização concorrente
            // entre `ChunkResposta` e o ticker de bombeamento (ou dois pares simultâneos).
            let reservado = self
                .fila_carga
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reservar_finalizacao(&info.workspace_id, &info.arquivo_uuid);
            if let Some(item) = reservado {
                self.finalizar_staging_e_notificar(item).await;
            }
        } else {
            self.emitir_progresso_arquivo_throttled(
                &info.workspace_id,
                &info.arquivo_uuid,
                &info.caminho_relativo,
                bytes_baixados,
                tamanho_bytes,
                progresso_pct,
                "down",
            );
        }
    }

    pub(super) async fn finalizar_staging_e_notificar(self: &Arc<Self>, item: ItemFilaCarga) {
        let g = Arc::clone(self);
        let bid = item.workspace_id.clone();
        let auuid = item.arquivo_uuid.clone();
        let res = tokio::task::spawn_blocking(move || -> ResRede<(String, super::carga::ResultadoFinalizacaoStaging)> {
            let caminho_workspace = g.localizar_caminho_workspace_por_id(&bid).ok_or_else(|| {
                ErroRede::Invalido(format!("workspace '{bid}' ausente ao finalizar staging"))
            })?;
            let dev = DeviceLocal::carregar_ou_criar_em(&g.pasta_atelier)
                .map_err(|e| ErroRede::Io(e.to_string()))?;
            let conn = crate::db::abrir_conexao_sync(&workspace::banco_da(&caminho_workspace), &dev)?;
            // Registra supressão de eco de escrita ANTES de mover do staging para o destino final no disco
            // (sem `registrar_remocao`, para não engolir uma remoção real do usuário nos próximos 3s),
            // resolvendo eventual colisão de caixa via consulta SQL direta O(k) (M6).
            if let Ok(Some(arq_pre)) = sync_arquivos::buscar_por_uuid(&conn, &auuid) {
                g.supressao_eco
                    .registrar_escrita(&bid, &arq_pre.caminho_relativo, &arq_pre.sha256_total);
                if let Ok(cam_final) = sync_arquivos::resolver_caminho_colisao_caixa_no_banco(
                    &conn,
                    &auuid,
                    &arq_pre.caminho_relativo,
                    sync_arquivos::fs_case_insensitive_padrao(),
                ) && cam_final != arq_pre.caminho_relativo
                {
                    g.supressao_eco
                        .registrar_escrita(&bid, &cam_final, &arq_pre.sha256_total);
                }
            }
            let fin = finalizar_arquivo_staging_com_modo_e_supressao(
                &g.pasta_atelier,
                Path::new(&caminho_workspace),
                &conn,
                &bid,
                &auuid,
                &dev.device_id,
                sync_arquivos::fs_case_insensitive_padrao(),
                Some(g.supressao_eco.as_ref()),
            )?;
            Ok((caminho_workspace, fin))
        })
        .await;

        match res {
            Ok(Ok((caminho_workspace, fin))) => {
                {
                    let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
                    fila.concluir_finalizacao(
                        &item.workspace_id,
                        &item.arquivo_uuid,
                        &item.sha256_total,
                    );
                    if fin.conflito_salvo {
                        fila.incrementar_conflitos_arquivo(1);
                    }
                }
                self.ultimo_ws_progresso_arquivo
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&(item.workspace_id.clone(), item.arquivo_uuid.clone(), "down"));
                self.hidratacao_notify.notify_waiters();

                if fin.conflito_salvo {
                    // M9: Inclui o caminho relativo real do backup criado em `.atelier-versoes/`.
                    let caminho_backup = fin
                        .backup_versao
                        .as_deref()
                        .and_then(|p| caminho_relativo_no_workspace(Path::new(&caminho_workspace), p));
                    self.emitir_tela(json!({
                        "acao": "rede",
                        "evento": "conflito_salvo",
                        "bancada_id": item.workspace_id,
                        "arquivo_uuid": item.arquivo_uuid,
                        "caminho_relativo": fin.caminho_final_rel,
                        "caminho_backup": caminho_backup,
                    }));
                }
                self.emitir_tela(json!({
                    "acao": "rede",
                    "evento": "arquivo_pronto",
                    "bancada_id": item.workspace_id,
                    "arquivo_uuid": item.arquivo_uuid,
                    "caminho_relativo": fin.caminho_final_rel,
                    "tamanho_bytes": fin.tamanho_bytes,
                }));
                // Evita tempestade de `mudou` a cada arquivo P2: emite imediatamente apenas para
                // arquivos estruturados (checklists/mapas/comentários) ou com throttle de 2s por bancada.
                let eh_estruturado = fin.caminho_final_rel.ends_with(".checklist.json")
                    || fin.caminho_final_rel.ends_with(".map.json")
                    || fin.caminho_final_rel.ends_with(".comentarios.json");
                let deve_emitir_mudou = eh_estruturado || {
                    let agora = Instant::now();
                    let mut mapa = self
                        .ultimo_ws_mudou_carga
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match mapa.get(&item.workspace_id) {
                        Some(&prev) if agora.saturating_duration_since(prev) < Duration::from_secs(2) => {
                            false
                        }
                        _ => {
                            inserir_throttle_com_teto(
                                &mut mapa,
                                item.workspace_id.clone(),
                                agora,
                                TETO_MAPA_WS_MUDOU_CARGA,
                                TTL_MAPA_WS_THROTTLE,
                            );
                            true
                        }
                    }
                };
                if deve_emitir_mudou {
                    self.emitir_tela(json!({
                        "acao": "mudou",
                        "bancada": chave_da_tela(&caminho_workspace),
                    }));
                }
            }
            Ok(Err(e)) => {
                let permanente = matches!(
                    e,
                    ErroRede::Cripto(_)
                        | ErroRede::Invalido(_)
                        | ErroRede::NaoAutorizado(_)
                        | ErroRede::FormatoInvalido(_)
                );
                {
                    let mut fila = self.fila_carga.lock().unwrap_or_else(|e| e.into_inner());
                    if permanente {
                        fila.concluir_finalizacao(
                            &item.workspace_id,
                            &item.arquivo_uuid,
                            &item.sha256_total,
                        );
                    } else {
                        fila.cancelar_reserva_finalizacao(&item.workspace_id, &item.arquivo_uuid);
                    }
                }
                self.hidratacao_notify.notify_waiters();
            }
            Err(_) => {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cancelar_reserva_finalizacao(&item.workspace_id, &item.arquivo_uuid);
                self.hidratacao_notify.notify_waiters();
            }
        }
    }

    /// Bombeia a `FilaCarga` (P0 antes de P2, "menores primeiro"): finaliza itens já completos
    /// (ex.: arquivos de 0 bytes ou retomadas 100% no staging) com reserva exclusiva (A1) e
    /// despacha `ChunkPedido` nos canais `CanalTransporte::Carga` ativos em modo **fail-closed**
    /// por bancadas autorizadas (M7), respeitando a janela em voo por par.
    async fn bombear_fila_carga(self: &Arc<Self>) {
        // 1. A1: Reserva exclusivamente e finaliza itens com todos os chunks prontos.
        let prontos = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .listar_prontas_para_finalizar();
        for item in prontos {
            if !self.workspace_habilitado_localmente(&item.workspace_id) {
                self.fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cancelar_workspace(&item.workspace_id);
                continue;
            }
            self.finalizar_staging_e_notificar(item).await;
        }

        let tem_pendentes = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tem_pendentes();
        if !tem_pendentes {
            return;
        }

        // 2. Garante abertura de canais Carga para pares online que ainda só têm Urgente.
        self.garantir_canais_carga_para_pares_online();

        let canais_carga = self.listar_canais_carga_normais();
        if canais_carga.is_empty() {
            // Fallback `par > librarian`: nenhum `Par` online no `canal_carga` → busca no Librarian.
            if !self.listar_librarians_conhecidos().is_empty() {
                let _ = self.baixar_chunks_pendentes_do_librarian().await;
            }
            return;
        }

        // 3. M6 + M7: Obtém snapshot em RAM de versões de K_bancada e bancadas autorizadas por par
        //    (zero abertura de catálogo/chaveiro quando quente; popula em `spawn_blocking` em cache miss).
        let cache = {
            let em_ram = self
                .cache_seguranca_carga
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            match em_ram {
                Some(arc) => arc,
                None => {
                    let g_ctx = Arc::clone(self);
                    match tokio::task::spawn_blocking(move || g_ctx.obter_cache_seguranca_carga())
                        .await
                    {
                        Ok(Ok(arc)) => arc,
                        _ => return,
                    }
                }
            }
        };

        // 4. M7: Fail-closed — pula qualquer par sem conjunto explícito e não-vazio de bancadas autorizadas!
        for (par_pub, tx) in canais_carga {
            if cache.suspensos.contains(&par_pub)
                || cache.estado_confianca.revogados.contains(&par_pub)
            {
                continue;
            }
            let Some(aut) = cache
                .workspaces_autorizados
                .get(&par_pub)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let aut_habilitadas: HashSet<String> = aut
                .iter()
                .filter(|bid| self.workspace_habilitado_localmente(bid))
                .cloned()
                .collect();
            if aut_habilitadas.is_empty() {
                continue;
            }
            loop {
                let prox = self
                    .fila_carga
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .proximo_chunk_a_pedir(par_pub, &aut_habilitadas);
                let Some(sel) = prox else {
                    break;
                };
                let chave_versao = cache
                    .versoes_workspace
                    .get(&sel.workspace_id)
                    .copied()
                    .unwrap_or(1);
                let msg = MensagemCarga::ChunkPedido {
                    pedido_id: sel.pedido_id,
                    workspace_id: sel.workspace_id,
                    arquivo_uuid: sel.arquivo_uuid,
                    caminho_relativo: sel.caminho_relativo,
                    sha256_total: sel.sha256_total,
                    indice_chunk: sel.indice_chunk,
                    chave_versao,
                };
                let Ok(bytes) = serde_json::to_vec(&msg) else {
                    self.fila_carga
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .liberar_pedido_em_voo(sel.pedido_id, None);
                    break;
                };
                if tx.send(bytes).await.is_err() {
                    self.fila_carga
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .liberar_pedido_em_voo(sel.pedido_id, None);
                    break;
                }
            }
        }

        // Fallback `par > librarian`: se após tentar todos os `Par`es online ainda restarem chunks
        // pendentes não atendidos por nenhum par, consulta o Librarian conectado.
        let ainda_pendentes = self
            .fila_carga
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tem_pendentes();
        if ainda_pendentes && !self.listar_librarians_conhecidos().is_empty() {
            let _ = self.baixar_chunks_pendentes_do_librarian().await;
        }
    }

    /// Coleta os `bancada_id`s na rede que este dispositivo possui localmente e sincroniza ativamente
    /// (nunca anunciando bancadas ocultas/privadas ou desabilitadas no Selective Sync).
    pub(super) fn coletar_meus_workspaces_ativos(&self, cat: &CatalogoDono) -> Vec<String> {
        let Ok(lista_cat) = cat.obter_ou_listar_workspaces_sync() else {
            return Vec::new();
        };
        let ids_rede: HashSet<String> = lista_cat.into_iter().map(|b| b.workspace_id).collect();
        let (workspaces_cfg, cfg_rede) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (cfg.workspaces.clone(), cfg.preferencias.rede.clone())
        };
        let mut ativas = BTreeSet::new();
        for b in &workspaces_cfg {
            if eh_workspace_somente_local(&b.caminho) {
                continue;
            }
            if let Some(bid) = ler_workspace_id_existente(&b.caminho)
                && ids_rede.contains(&bid)
                && workspace_habilitado_em_config(&cfg_rede, &bid)
            {
                ativas.insert(bid);
            }
        }
        ativas.into_iter().collect()
    }

    fn calcular_metricas_workspaces(
        &self,
        workspaces: &[workspace::Workspace],
        cfg_rede: &ConfigRede,
        proprio_device_id: Option<&str>,
        cat_opt: Option<&CatalogoDono>,
        estado_opt: Option<&EstadoConfianca>,
    ) -> (u64, u64, u64) {
        let rastreador_snap = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut peers_por_workspace: HashMap<String, Vec<([u8; 32], String)>> = HashMap::new();
        let mut peers_par: Vec<([u8; 32], String)> = Vec::new();
        let mut workspaces_no_catalogo: BTreeSet<String> = BTreeSet::new();
        if let (Some(cat), Some(estado)) = (cat_opt, estado_opt) {
            if let Ok(bs) = cat.obter_ou_listar_workspaces_sync() {
                workspaces_no_catalogo.extend(bs.into_iter().map(|b| b.workspace_id));
            }
            for (&pk, reg) in &estado.dispositivos {
                if reg.status != EstadoDispositivo::Ativo {
                    continue;
                }
                if proprio_device_id.is_some_and(|meu| meu == reg.device_id) {
                    continue;
                }
                match reg.papel {
                    PapelDispositivo::Par => {
                        peers_par.push((pk, reg.device_id.clone()));
                    }
                    PapelDispositivo::Companion => {
                        if let Ok(aut) = workspaces_autorizados_para_par(cat, estado, reg) {
                            for bid in aut {
                                peers_por_workspace
                                    .entry(bid)
                                    .or_default()
                                    .push((pk, reg.device_id.clone()));
                            }
                        }
                    }
                    PapelDispositivo::Librarian => {}
                }
            }
        }

        let mut pendencias_total: u64 = 0;
        let mut conflitos_total: u64 = 0;
        let mut inbox_total: u64 = 0;

        for b in workspaces {
            let arq = workspace::banco_da(&b.caminho);
            if !arq.exists() {
                continue;
            }
            let Ok(conn) = Connection::open_with_flags(
                &arq,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) else {
                continue;
            };
            let bid = conn
                .query_row(
                    "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or_default();

            // Selective Sync: bancada desabilitada ou oculta nesta máquina não conta em métricas de sync!
            if !bid.is_empty() && !workspace_habilitado_em_config(cfg_rede, &bid) {
                continue;
            }

            let pend = if workspaces_no_catalogo.contains(&bid) {
                let mut peers: Vec<String> = peers_par
                    .iter()
                    .filter(|(pk, _)| !rastreador_snap.workspace_ausente_no_par(&bid, pk))
                    .map(|(_, id)| id.clone())
                    .collect();
                if let Some(comp_peers) = peers_por_workspace.get(&bid) {
                    peers.extend(
                        comp_peers
                            .iter()
                            .filter(|(pk, _)| !rastreador_snap.workspace_ausente_no_par(&bid, pk))
                            .map(|(_, id)| id.clone()),
                    );
                }
                contar_pendencias_workspace(&conn, &peers).unwrap_or(0)
            } else {
                0
            };
            let conf = contar_conflitos_texto_workspace(&conn).unwrap_or(0);
            let inbox: i64 = conn
                .query_row("SELECT COUNT(*) FROM sync_inbox", [], |r| r.get(0))
                .unwrap_or(0);
            pendencias_total = pendencias_total.saturating_add(pend);
            conflitos_total = conflitos_total.saturating_add(conf);
            inbox_total = inbox_total.saturating_add(inbox.max(0) as u64);
        }

        (pendencias_total, conflitos_total, inbox_total)
    }

    /// A2 + Selective Sync: Avalia `p1_em_dia` considerando **APENAS os pares atualmente ONLINE**
    /// e apenas as bancadas do catálogo habilitadas localmente nesta máquina que aquele par online
    /// realmente possui / tem autorização (respeitando `bancada_ausente = true`), sem ficar travado
    /// em `false` por pares offline ou bancadas desabilitadas.
    fn calcular_p1_em_dia(
        &self,
        cfg_rede: &ConfigRede,
        workspaces: &[workspace::Workspace],
        inbox_total: u64,
        cat_opt: Option<&CatalogoDono>,
        estado_opt: Option<&EstadoConfianca>,
    ) -> bool {
        if inbox_total > 0 {
            return false;
        }
        if cfg_rede.estado != "ativa" {
            return true;
        }
        // chat: ops que ainda não chegaram a um par online (ou esperam dependência) tiram o `em dia`
        if self
            .sync_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .tem_pendencias_chat()
        {
            return false;
        }
        let pares_online: Vec<[u8; 32]> = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.iter()
                .filter_map(|(pk, lista)| {
                    lista
                        .iter()
                        .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
                        .then_some(*pk)
                })
                .collect()
        };
        if pares_online.is_empty() {
            return true;
        }

        // M7: Snapshot leve de `fronteira_p1` em memória — solta o mutex ANTES de abrir qualquer SQLite!
        let rastreador_snap = self
            .fronteira_p1
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let (Some(cat), Some(estado)) = (cat_opt, estado_opt) else {
            return true;
        };
        let workspaces_locais: HashMap<String, String> = workspaces
            .iter()
            .filter_map(|b| ler_workspace_id_existente(&b.caminho).map(|id| (id, b.caminho.clone())))
            .collect();

        for par_pub in pares_online {
            let Some(reg) = estado.dispositivos.get(&par_pub) else {
                continue;
            };
            if reg.status != EstadoDispositivo::Ativo
                || matches!(
                    reg.papel,
                    PapelDispositivo::Librarian | PapelDispositivo::Companion
                )
            {
                continue;
            }
            let Ok(autorizadas) = workspaces_autorizados_para_par(cat, estado, reg) else {
                continue;
            };
            for bid in autorizadas {
                if !workspace_habilitado_em_config(cfg_rede, &bid) {
                    continue;
                }
                let Some(caminho_local) = workspaces_locais.get(&bid) else {
                    continue;
                };
                if rastreador_snap.workspace_ausente_no_par(&bid, &par_pub) {
                    continue;
                }
                match rastreador_snap.fronteira(&bid, &par_pub) {
                    Some(f) if f.em_dia => {}
                    _ => return false,
                }
                let arq = workspace::banco_da(caminho_local);
                if arq.exists()
                    && let Ok(conn) = Connection::open_with_flags(
                        &arq,
                        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )
                    && contar_pendencias_workspace(&conn, std::slice::from_ref(&reg.device_id))
                        .unwrap_or(0)
                        > 0
                {
                    return false;
                }
            }
        }
        true
    }

    fn p1_em_dia_atual(&self) -> bool {
        let (cfg_rede, workspaces_cfg) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (cfg.preferencias.rede.clone(), cfg.workspaces.clone())
        };
        let dev_id = ler_device_existente(&self.pasta_atelier).map(|d| d.device_id);
        let caminho_cat = self.caminho_catalogo();
        let cat_opt = if caminho_cat.exists() {
            CatalogoDono::abrir(&caminho_cat).ok()
        } else {
            None
        };
        let estado_opt = cat_opt
            .as_ref()
            .and_then(|c| c.reconstruir_estado_atual().ok());
        let (_, _, inbox) = self.calcular_metricas_workspaces(
            &workspaces_cfg,
            &cfg_rede,
            dev_id.as_deref(),
            cat_opt.as_ref(),
            estado_opt.as_ref(),
        );
        self.calcular_p1_em_dia(
            &cfg_rede,
            &workspaces_cfg,
            inbox,
            cat_opt.as_ref(),
            estado_opt.as_ref(),
        )
    }

    async fn p1_em_dia_atual_async(self: &Arc<Self>) -> bool {
        let g = Arc::clone(self);
        tokio::task::spawn_blocking(move || g.p1_em_dia_atual())
            .await
            .unwrap_or(false)
    }
}

struct ReservaEmVoo<'a> {
    mapa: &'a Mutex<HashMap<([u8; 32], String), i64>>,
    chave: ([u8; 32], String),
    confirmado: bool,
}

impl<'a> ReservaEmVoo<'a> {
    fn tentar_reservar(
        mapa: &'a Mutex<HashMap<([u8; 32], String), i64>>,
        par_pub: [u8; 32],
        workspace_id: &str,
        desde_seq: i64,
    ) -> Option<Self> {
        let chave = (par_pub, workspace_id.to_string());
        let mut g = mapa.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&atual) = g.get(&chave)
            && (atual < 0 || atual > desde_seq)
        {
            return None;
        }
        g.insert(chave.clone(), -1);
        Some(Self {
            mapa,
            chave,
            confirmado: false,
        })
    }

    fn confirmar(mut self, seq_fim: i64) {
        let mut g = self.mapa.lock().unwrap_or_else(|e| e.into_inner());
        g.insert(self.chave.clone(), seq_fim);
        self.confirmado = true;
    }
}

impl Drop for ReservaEmVoo<'_> {
    fn drop(&mut self) {
        if !self.confirmado {
            let mut g = self.mapa.lock().unwrap_or_else(|e| e.into_inner());
            if g.get(&self.chave) == Some(&-1) {
                g.remove(&self.chave);
            }
        }
    }
}

/// A rede conhece o dono: grava o `dono_id` local no `atelier.db` da bancada, para a quarentena saber
/// distinguir o arquivo de terceiro do nosso. Só escreve quando o valor muda.
/// Serializa um quadro `conversa_streaming` garantindo que o frame (JSON + 1 byte de tag) fique estritamente abaixo
/// de `TETO_QUADRO_STREAMING_COMPANION` (< `LIMITE_FRAME_PADRAO`): acima de 4 MiB o transporte rejeita o frame e
/// derruba a conexão inteira. Quadro grande demais é reduzido (e logado), nunca descartado em silêncio.
fn serializar_quadro_streaming(
    workspace_id: &str,
    conversa_uuid: &str,
    mandatario_geracao: i64,
    evento: Value,
) -> Option<Vec<u8>> {
    let mut quadro = MensagemRpc::ConversaStreaming {
        workspace_id: workspace_id.to_string(),
        conversa_uuid: conversa_uuid.to_string(),
        mandatario_geracao,
        evento,
    };
    let bytes = match serde_json::to_vec(&quadro) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("atelier: conversa_streaming não serializou (conversa {conversa_uuid}): {e}");
            return None;
        }
    };
    if bytes.len() < companion_rpc::TETO_QUADRO_STREAMING_COMPANION {
        return Some(bytes);
    }
    let bruto = bytes.len();
    let MensagemRpc::ConversaStreaming { evento, .. } = &mut quadro else { return Some(bytes) };
    let op = evento["op"].as_str().unwrap_or("?").to_string();
    // tamanho do envelope: o quadro sem o evento
    let envelope = bruto.saturating_sub(serde_json::to_vec(&*evento).map(|b| b.len()).unwrap_or(0));
    let orcamento = companion_rpc::TETO_QUADRO_STREAMING_COMPANION.saturating_sub(envelope + 64);
    companion_rpc::limitar_evento_streaming_companion(evento, orcamento);
    match serde_json::to_vec(&quadro) {
        Ok(b) if b.len() < companion_rpc::TETO_QUADRO_STREAMING_COMPANION => {
            eprintln!(
                "atelier: conversa_streaming op={op} reduzido de {bruto} para {} bytes (conversa {conversa_uuid}, teto {})",
                b.len(),
                companion_rpc::TETO_QUADRO_STREAMING_COMPANION
            );
            Some(b)
        }
        Ok(b) => {
            eprintln!(
                "atelier: conversa_streaming op={op} segue com {} bytes após reduzir; quadro descartado (conversa {conversa_uuid})",
                b.len()
            );
            None
        }
        Err(e) => {
            eprintln!("atelier: conversa_streaming não serializou após reduzir (conversa {conversa_uuid}): {e}");
            None
        }
    }
}

/// Par abreviado (8 primeiros hex da chave pública) para o `erros.log`: identifica sem expor a chave inteira.
fn abreviar_par_log(par_pub: &[u8; 32]) -> String {
    hex_minusculo(&par_pub[..4])
}

/// Descreve, para o `erros.log`, por que o loop de heartbeat de um canal terminou. Só devolve o motivo técnico do
/// transporte (nunca texto de mensagem, token ou segredo).
fn descrever_fim_canal(fim: &Result<(), String>) -> String {
    let Err(m) = fim else {
        return "fechado sem erro (EOF do par ou fila de saída encerrada)".to_string();
    };
    let baixo = m.to_lowercase();
    let classe = if baixo.contains("heartbeat expirado") {
        "timeout de leitura (heartbeat sem resposta)"
    } else if baixo.contains("tempo esgotado ao escrever") {
        "timeout de escrita (par não drenou o frame a tempo)"
    } else if baixo.contains("frame excede limite") {
        "frame de saída acima do limite (rejeitado antes de enviar)"
    } else if baixo.contains("frame recebido excede") {
        "frame recebido acima do limite"
    } else if baixo.contains("connection reset") || baixo.contains("broken pipe") {
        "reset da conexão pelo par"
    } else if baixo.contains("eof") || baixo.contains("end of file") {
        "EOF (par fechou a conexão)"
    } else if baixo.contains("cancelamento local") {
        "cancelamento local"
    } else if baixo.contains("tag de quadro") || baixo.contains("quadro") {
        "erro de protocolo (quadro inválido)"
    } else {
        "erro de transporte"
    };
    let detalhe: String = m.chars().take(200).collect();
    format!("{classe} — {detalhe}")
}

fn registrar_dono_local_no_workspace(conn: &Connection, dono_id: &str) {
    if crate::sync::quarentena::ler_dono_local(conn).ok().flatten().as_deref() == Some(dono_id) {
        return;
    }
    if let Err(e) = crate::sync::quarentena::registrar_dono_local(conn, dono_id) {
        eprintln!("[atelier-sync] aviso: falha ao registrar dono local para a quarentena: {e}");
    }
}

fn garantir_semente_p1_sync(conn: &Connection, dev: &DeviceLocal, caminho_banc: &str) {
    if let Err(e) = semear_sync_ops_iniciais(conn, dev, Some(Path::new(caminho_banc))) {
        eprintln!(
            "[atelier-sync] aviso: falha ao semear sync_ops iniciais em '{caminho_banc}' (será retentado): {e}"
        );
    }
}

struct RespostaWatermarksPedido {
    resposta: MensagemP1,
    pedido_reverso: Option<MensagemP1>,
}

struct EfeitoWatermarksResposta {
    fronteira: Option<FronteiraP1>,
    proximo_lote: Option<SyncOpsLote>,
    workspace_ausente: bool,
    _precisa_rebase_local: bool,
}

impl EfeitoWatermarksResposta {
    fn vazio() -> Self {
        Self {
            fronteira: None,
            proximo_lote: None,
            workspace_ausente: false,
            _precisa_rebase_local: false,
        }
    }
}

struct EfeitoCatalogoSync {
    res: super::sync_catalogo::ResultadoSyncCatalogo,
    nova_k_rede: Option<ChaveSimetrica>,
    precisa_push_catalogo_volta: bool,
    precisa_broadcast_catalogo: bool,
}

struct EfeitoLoteRemoto {
    workspace_id: String,
    res: super::sync_p1::ResultadoAplicacaoLote,
    fronteira: FronteiraP1,
}

struct EfeitoCofreLoteRemoto {
    workspace_id: String,
    ate_seq: i64,
    ultimo_hlc: String,
    aplicadas: u32,
}

/// Exige que tanto o nó local quanto `par_pub` sejam dispositivos `Par` ativos (não revogados,
/// não suspensos, nunca `Companion` nem `Librarian`) para operar no sync do cofre.
fn exigir_par_ativo_cofre<'a>(
    cat: &CatalogoDono,
    estado: &'a EstadoConfianca,
    proprio_pub: &[u8; 32],
    par_pub: &[u8; 32],
) -> ResRede<&'a RegistroDispositivo> {
    if estado
        .dispositivos
        .get(proprio_pub)
        .is_none_or(|r| r.papel != PapelDispositivo::Par || r.status != EstadoDispositivo::Ativo)
    {
        return Err(ErroRede::NaoAutorizado(
            "dispositivo local não autorizado a sincronizar o cofre".into(),
        ));
    }
    if estado.revogados.contains(par_pub) {
        return Err(ErroRede::DispositivoRevogado(
            "dispositivo revogado não pode sincronizar o cofre".into(),
        ));
    }
    if cat.esta_suspenso(par_pub)? {
        return Err(ErroRede::NaoAutorizado(
            "dispositivo suspenso não pode sincronizar o cofre".into(),
        ));
    }
    let reg = estado.dispositivos.get(par_pub).ok_or_else(|| {
        ErroRede::NaoAutorizado("dispositivo não consta no log assinado para o cofre".into())
    })?;
    if reg.papel != PapelDispositivo::Par {
        return Err(ErroRede::NaoAutorizado(format!(
            "dispositivo com papel '{}' não tem permissão para sincronizar o cofre",
            reg.papel.as_str()
        )));
    }
    match reg.status {
        EstadoDispositivo::Ativo => Ok(reg),
        EstadoDispositivo::Revogado => Err(ErroRede::DispositivoRevogado(
            "dispositivo revogado não pode sincronizar o cofre".into(),
        )),
        EstadoDispositivo::Aposentado => Err(ErroRede::NaoAutorizado(
            "dispositivo aposentado não pode sincronizar o cofre".into(),
        )),
        EstadoDispositivo::Suspenso => Err(ErroRede::NaoAutorizado(
            "dispositivo suspenso não pode sincronizar o cofre".into(),
        )),
    }
}

/// Extrai estritamente os 9 campos da allowlist global de [`bancada::Preferencias`] em JSON.
///
/// Nunca serializa `zoom`, `janela`, `captura`, `backup`, `lixeira`, `telemetria`, `rede` ou
/// `agentes` (anti-RCE cross-device).
pub(crate) fn extrair_preferencias_globais_allowlist(
    prefs: &workspace::Preferencias,
) -> ResRede<Vec<(&'static str, String)>> {
    fn ser<T: Serialize>(v: &T) -> ResRede<String> {
        serde_json::to_string(v).map_err(|e| {
            ErroRede::FormatoInvalido(format!("erro serializando preferência global: {e}"))
        })
    }
    Ok(vec![
        ("tema", ser(&prefs.tema)?),
        ("idioma", ser(&prefs.idioma)?),
        ("painel_padrao", ser(&prefs.painel_padrao)?),
        ("conversa_agente", ser(&prefs.conversa_agente)?),
        ("editor", ser(&prefs.editor)?),
        ("atalhos", ser(&prefs.atalhos)?),
        ("graficos", ser(&prefs.graficos)?),
        ("orquestrador", ser(&prefs.orquestrador)?),
        ("atualizacao", ser(&prefs.atualizacao)?),
    ])
}

/// Valida e aplica somente campos da allowlist global em `prefs` sem nunca tocar em campos locais.
///
/// Valores JSON malformados ou chaves fora da allowlist são ignorados com segurança sem corromper
/// o `config.toml`. Retorna `(quantidade_aplicada, orquestrador_mudou)`.
pub(crate) fn aplicar_preferencias_globais_validadas(
    prefs: &mut workspace::Preferencias,
    entradas: &[PreferenciaGlobalSync],
    pasta_atelier: &Path,
) -> (usize, bool) {
    const MAX_ATRASO_EDITOR_MS: u32 = 60_000;
    const MAX_DIRETIVAS_ORQUESTRADOR: usize = 32_768;

    let mut aplicadas = 0usize;
    let mut orquestrador_mudou = false;

    for e in entradas {
        match e.chave.as_str() {
            "tema" => {
                if let Ok(v) = serde_json::from_str::<String>(&e.valor_json)
                    && crate::temas::existe_em(pasta_atelier, &v)
                    && prefs.tema != v
                {
                    prefs.tema = v;
                    aplicadas += 1;
                }
            }
            "idioma" => {
                if let Ok(v) = serde_json::from_str::<String>(&e.valor_json)
                    && !v.trim().is_empty()
                    && prefs.idioma != v
                {
                    prefs.idioma = v;
                    aplicadas += 1;
                }
            }
            "painel_padrao" => {
                if let Ok(v) = serde_json::from_str::<String>(&e.valor_json)
                    && prefs.painel_padrao != v
                {
                    prefs.painel_padrao = v;
                    aplicadas += 1;
                }
            }
            "conversa_agente" => {
                if let Ok(v) = serde_json::from_str::<String>(&e.valor_json)
                    && !v.trim().is_empty()
                    && prefs.conversa_agente != v
                {
                    prefs.conversa_agente = v;
                    aplicadas += 1;
                }
            }
            "editor" => {
                if let Ok(v) = serde_json::from_str::<workspace::EditorArquivos>(&e.valor_json)
                    && matches!(v.auto_salvar.as_str(), "desligado" | "atraso" | "foco")
                    && v.atraso_ms <= MAX_ATRASO_EDITOR_MS
                    && serde_json::to_value(&prefs.editor).ok() != serde_json::to_value(&v).ok()
                {
                    prefs.editor = v;
                    aplicadas += 1;
                }
            }
            "atalhos" => {
                if let Ok(v) = serde_json::from_str::<BTreeMap<String, String>>(&e.valor_json)
                    && prefs.atalhos != v
                {
                    prefs.atalhos = v;
                    aplicadas += 1;
                }
            }
            "graficos" => {
                if let Ok(v) = serde_json::from_str::<workspace::Graficos>(&e.valor_json)
                    && serde_json::to_value(&prefs.graficos).ok() != serde_json::to_value(&v).ok()
                {
                    prefs.graficos = v;
                    aplicadas += 1;
                }
            }
            "orquestrador" => {
                if let Ok(v) = serde_json::from_str::<workspace::Orquestrador>(&e.valor_json)
                    && v.juntas.is_none_or(|j| (1..=16).contains(&j))
                    && v.diretivas.len() <= MAX_DIRETIVAS_ORQUESTRADOR
                    && v.diretivas
                        .iter()
                        .map(|(k, val)| k.len().saturating_add(val.len()))
                        .sum::<usize>()
                        <= MAX_DIRETIVAS_ORQUESTRADOR
                    && serde_json::to_value(&prefs.orquestrador).ok()
                        != serde_json::to_value(&v).ok()
                {
                    prefs.orquestrador = v;
                    aplicadas += 1;
                    orquestrador_mudou = true;
                }
            }
            "atualizacao" => {
                if let Ok(v) = serde_json::from_str::<workspace::Atualizacao>(&e.valor_json)
                    && serde_json::to_value(&prefs.atualizacao).ok()
                        != serde_json::to_value(&v).ok()
                {
                    prefs.atualizacao = v;
                    aplicadas += 1;
                }
            }
            _ => {
                // Allowlist estrita anti-RCE: ignora qualquer chave fora das 9 permitidas
                // (`zoom`, `janela`, `captura`, `backup`, `lixeira`, `telemetria`, `rede`, `agentes`).
            }
        }
    }

    (aplicadas, orquestrador_mudou)
}

fn calcular_arquivos_baixando_conversa(
    workspace_caminho: &str,
    conversa_uuid: &str,
) -> ArquivosBaixandoUi {
    let u = conversa_uuid.trim();
    if u.is_empty() {
        return ArquivosBaixandoUi::default();
    }
    let arq_db = workspace::banco_da(workspace_caminho);
    if !arq_db.exists() {
        return ArquivosBaixandoUi::default();
    }
    let Ok(conn) = Connection::open_with_flags(
        &arq_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return ArquivosBaixandoUi::default();
    };
    let prefixo = format!("conversas/{u}");
    let Ok(ativos) = sync_arquivos::listar_ativos_sob_prefixo(&conn, &prefixo) else {
        return ArquivosBaixandoUi::default();
    };
    let mut qtd = 0u64;
    let mut bytes = 0u64;
    for a in ativos {
        if a.estado_local == "local" {
            continue;
        }
        qtd = qtd.saturating_add(1);
        let baixados_est: u64 = a
            .chunks
            .iter()
            .take(a.staging_baixados as usize)
            .map(|c| c.tamanho as u64)
            .sum();
        bytes = bytes.saturating_add(a.tamanho_bytes.saturating_sub(baixados_est));
    }
    ArquivosBaixandoUi { qtd, bytes }
}

fn listar_arquivos_em_download_conversa(
    workspace_caminho: &str,
    conversa_uuid: &str,
) -> Vec<String> {
    let arq_db = workspace::banco_da(workspace_caminho);
    if !arq_db.exists() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open_with_flags(
        &arq_db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return Vec::new();
    };
    crate::conversa::arquivos_em_download_da_conversa(&conn, conversa_uuid)
}

fn chave_da_tela(caminho: &str) -> String {
    caminho.to_lowercase().replace('/', "\\")
}

/// Bancada conhecida deste PC (catálogo da rede ∪ configuração local) que pode ser liberada a um
/// `Companion`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkspaceCandidata {
    /// UUID canônico (`sync_meta.bancada_id`).
    pub workspace_id: String,
    /// Nomes conhecidos (catálogo e pasta local podem divergir após um rename).
    pub nomes: Vec<String>,
    /// Pasta local, se a bancada existe neste PC.
    pub caminho: Option<String>,
    /// Há entrada no catálogo e `K_bancada` no anel (única forma de o celular receber a chave).
    pub compartilhada: bool,
}

fn nome_para_erro(c: &WorkspaceCandidata) -> &str {
    c.nomes.first().map(String::as_str).unwrap_or(&c.workspace_id)
}

/// Resolve cada item de `pedidas` para o `bancada_id` canônico (UUID). Aceita, nesta ordem:
/// UUID puro ou `bancada:<uuid>`; caminho da pasta; nome (exato, depois sem diferenciar maiúsculas).
///
/// - Deduplica preservando a ordem do pedido; itens vazios são ignorados.
/// - Nome que bate em mais de uma bancada é erro (pede o ID).
/// - **Nunca descarta em silêncio:** item desconhecido, ou bancada ainda não compartilhada na rede
///   (sem `K_bancada` para entregar), devolve `Err` em português apontando qual item.
fn resolver_workspaces_autorizados(
    pedidas: &[String],
    candidatas: &[WorkspaceCandidata],
) -> ResRede<Vec<String>> {
    let mut saida: Vec<String> = Vec::new();
    for bruto in pedidas {
        let item = bruto.trim();
        if item.is_empty() {
            continue;
        }
        let sem_prefixo = item.strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE).map(str::trim).unwrap_or(item);

        let por_id = candidatas
            .iter()
            .find(|c| c.workspace_id.eq_ignore_ascii_case(sem_prefixo));
        let escolhida: &WorkspaceCandidata = if let Some(c) = por_id {
            c
        } else {
            let item_caminho = item.trim_end_matches(['/', '\\']);
            let por_caminho = candidatas.iter().find(|c| {
                c.caminho.as_deref().is_some_and(|p| {
                    workspace::mesmo_caminho(p.trim_end_matches(['/', '\\']), item_caminho)
                })
            });
            if let Some(c) = por_caminho {
                c
            } else {
                let exatas: Vec<&WorkspaceCandidata> = candidatas
                    .iter()
                    .filter(|c| c.nomes.iter().any(|n| n.trim() == item))
                    .collect();
                let achadas = if exatas.is_empty() {
                    let minusc = item.to_lowercase();
                    candidatas
                        .iter()
                        .filter(|c| c.nomes.iter().any(|n| n.trim().to_lowercase() == minusc))
                        .collect()
                } else {
                    exatas
                };
                match achadas.as_slice() {
                    [] => {
                        return Err(ErroRede::Invalido(format!(
                            "bancada '{item}' não encontrada: informe o ID, o nome ou o caminho de uma bancada deste PC ou da Rede Pessoal"
                        )));
                    }
                    [unica] => unica,
                    varias => {
                        let ids: Vec<&str> = varias.iter().map(|c| c.workspace_id.as_str()).collect();
                        return Err(ErroRede::Invalido(format!(
                            "o nome '{item}' corresponde a {} bancadas ({}): informe o ID da bancada",
                            varias.len(),
                            ids.join(", ")
                        )));
                    }
                }
            }
        };
        if !escolhida.compartilhada {
            return Err(ErroRede::Invalido(format!(
                "a bancada '{}' ainda não está compartilhada na Rede Pessoal; publique-a antes de liberá-la ao celular",
                nome_para_erro(escolhida)
            )));
        }
        if !saida.contains(&escolhida.workspace_id) {
            saida.push(escolhida.workspace_id.clone());
        }
    }
    Ok(saida)
}

fn workspaces_autorizados_para_par(
    cat: &CatalogoDono,
    estado: &EstadoConfianca,
    reg: &RegistroDispositivo,
) -> ResRede<Vec<String>> {
    match reg.papel {
        PapelDispositivo::Par => Ok(cat
            .obter_ou_listar_workspaces_sync()?
            .into_iter()
            .map(|b| b.workspace_id)
            .collect()),
        PapelDispositivo::Companion => {
            let mut ids = BTreeSet::new();
            for env in cat.listar_envelopes_para_destinatario(&reg.x25519_pub)? {
                if env.tipo_chave == TipoChave::Workspace
                    && estado.hashes_envelopes_vigentes.contains(&env.hash_blake3)
                {
                    let bid = env
                        .escopo_id
                        .strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE)
                        .unwrap_or(&env.escopo_id)
                        .to_string();
                    ids.insert(bid);
                }
            }
            Ok(ids.into_iter().collect())
        }
        PapelDispositivo::Librarian => Ok(Vec::new()),
    }
}

fn exigir_par_autorizado_workspace<'a>(
    _cat: &CatalogoDono,
    estado: &'a EstadoConfianca,
    par_pub: &[u8; 32],
    workspace_id: &str,
) -> ResRede<&'a RegistroDispositivo> {
    if estado.revogados.contains(par_pub) {
        return Err(ErroRede::DispositivoRevogado(
            "dispositivo está revogado no log".into(),
        ));
    }
    let reg = estado.dispositivos.get(par_pub).ok_or_else(|| {
        ErroRede::NaoAutorizado("dispositivo não consta no log de confiança".into())
    })?;
    if reg.status != EstadoDispositivo::Ativo {
        return Err(ErroRede::NaoAutorizado(
            "dispositivo não está ativo no log de confiança".into(),
        ));
    }
    match reg.papel {
        PapelDispositivo::Par => Ok(reg),
        // Companion v0.6.0: o protocolo P1 de dados de bancada é só entre Pares (o app usa RPCs explícitos).
        PapelDispositivo::Companion => Err(ErroRede::NaoAutorizado(format!(
            "dispositivo companion não está autorizado ao protocolo P1 da bancada '{workspace_id}'"
        ))),
        PapelDispositivo::Librarian => Err(ErroRede::NaoAutorizado(
            "dispositivo librarian não tem acesso ao protocolo P1 de bancadas".into(),
        )),
    }
}

// ---------- Funções puras / auxiliares ----------

fn carregar_identidade_transporte(
    caminho_catalogo: &Path,
    chaveiro: &dyn CofreChavesRede,
) -> ResRede<IdentidadeTransporte> {
    let cat = CatalogoDono::abrir(caminho_catalogo)?;
    let id = cat.obter_identidade()?.ok_or_else(|| {
        ErroRede::Invalido("identidade de rede não encontrada no catálogo".into())
    })?;
    let anel = chaveiro
        .carregar_anel(&id.dono_id)?
        .ok_or_else(|| {
            ErroRede::ChaveiroIndisponivel("anel de chaves da rede ausente no chaveiro".into())
        })?;
    if anel.k_rede.is_empty() {
        return Err(ErroRede::Cripto("K_rede ausente no anel de chaves".into()));
    }
    // Carência multi-chave (A2): limita às últimas 2 versões (vigente + imediatamente anterior).
    let k_rede_vigentes: Vec<(u32, ChaveSimetrica)> = anel
        .k_rede
        .iter()
        .rev()
        .take(2)
        .map(|(&v, k)| (v, ChaveSimetrica::de_bytes(*k)))
        .collect();
    let device_pub = anel.device_ed25519_pub();
    let reg_at = cat.obter_atestado(&device_pub)?.ok_or_else(|| {
        ErroRede::VigenciaInvalida("atestado de vigência local ausente no catálogo".into())
    })?;
    if reg_at.anulado_em.is_some() {
        return Err(ErroRede::VigenciaInvalida(
            "atestado de vigência local foi anulado".into(),
        ));
    }
    Ok(IdentidadeTransporte {
        k_rede_vigentes,
        chave_privada: SigningKey::from_bytes(&anel.device_ed25519_priv),
        atestado: reg_at.atestado,
    })
}

fn exigir_admin_no_catalogo(caminho_catalogo: &Path, chaveiro: &dyn CofreChavesRede) -> ResRede<()> {
    let cat = CatalogoDono::abrir(caminho_catalogo)?;
    let id = cat
        .obter_identidade()?
        .ok_or_else(|| ErroRede::Invalido("identidade de rede não inicializada".into()))?;
    let anel = chaveiro
        .carregar_anel(&id.dono_id)?
        .ok_or_else(|| ErroRede::ChaveiroIndisponivel("anel de chaves ausente no chaveiro".into()))?;
    let estado = cat.reconstruir_estado_atual()?;
    if !estado.eh_admin_ativo(&anel.device_ed25519_pub()) {
        return Err(ErroRede::NaoAutorizado(
            "esta ação exige um dispositivo com capacidade 'admin' ativa".into(),
        ));
    }
    Ok(())
}

/// Lista interfaces privadas elegíveis (LAN/Tailscale/CGNAT) disponíveis nesta máquina.
pub fn listar_interfaces_elegiveis() -> ResRede<Vec<InterfaceElegivel>> {
    listar_interfaces_privadas()
}

fn carregar_atestados_ativos(cat: &CatalogoDono) -> ResRede<HashMap<[u8; 32], AtestadoVigencia>> {
    Ok(cat
        .listar_atestados()?
        .into_iter()
        .filter(|a| a.anulado_em.is_none())
        .map(|a| (a.device_pub, a.atestado))
        .collect())
}

fn pasta_tem_cofre(caminho_local: &str) -> bool {
    Path::new(caminho_local).join(crate::cofre::ARQUIVO).exists()
}

pub(super) fn agora_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn ler_device_existente(pasta_atelier: &Path) -> Option<DeviceLocal> {
    let arq = pasta_atelier.join("device.toml");
    let texto = std::fs::read_to_string(arq).ok()?;
    let dev: DeviceLocal = toml::from_str(&texto).ok()?;
    if dev.device_id.trim().is_empty() {
        None
    } else {
        Some(dev)
    }
}

const CHAVE_META_SOMENTE_LOCAL: &str = "rede_somente_local";

pub(crate) fn workspace_habilitado_em_config(cfg_rede: &ConfigRede, workspace_id: &str) -> bool {
    let bid = workspace_id.trim();
    if bid.is_empty() {
        return false;
    }
    if cfg_rede.workspaces_ocultos.iter().any(|o| o == bid) {
        return false;
    }
    match &cfg_rede.workspaces_sincronizados {
        None => true,
        Some(ids) => ids.iter().any(|id| id == bid),
    }
}

/// Valida que um caminho de bancada é seguro para remoção local (`fs::remove_dir_all`),
/// rejeitando caminhos relativos, symlinks, diretórios críticos do sistema (`/` / raiz / `home` /
/// `pasta_atelier` / as duas raízes de workspaces, `pasta_atelier/bancadas` e `pasta_atelier/workspaces`)
/// e pastas sem estrutura reconhecida de bancada.
fn validar_caminho_remocao_local(pasta_atelier: &Path, caminho: &str) -> ResRede<()> {
    let p = Path::new(caminho.trim());
    if !p.is_absolute() || p.parent().is_none() {
        return Err(ErroRede::Invalido(format!(
            "caminho de workspace inválido para remoção local: '{}'",
            p.display()
        )));
    }
    let norm = |path: &Path| {
        path.to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .replace('\\', "/")
    };
    let p_norm = norm(p);
    let atelier_norm = norm(pasta_atelier);
    let raizes_norm: Vec<String> = workspace::raizes_workspaces_em(pasta_atelier)
        .iter()
        .map(|r| norm(r))
        .collect();
    let mesmo_str = |a: &str, b: &str| {
        if cfg!(windows) {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    if mesmo_str(&p_norm, &atelier_norm) || raizes_norm.iter().any(|r| mesmo_str(&p_norm, r)) {
        return Err(ErroRede::Invalido(
            "recusado: não é permitido remover a pasta raiz do atelier".into(),
        ));
    }
    if let Some(home) = dirs::home_dir() {
        let home_norm = norm(&home);
        if mesmo_str(&p_norm, &home_norm) {
            return Err(ErroRede::Invalido(
                "recusado: não é permitido remover o diretório home do usuário".into(),
            ));
        }
    }
    if p.exists() {
        let meta = std::fs::symlink_metadata(p).map_err(|e| {
            ErroRede::Io(format!("falha ao verificar pasta '{}': {e}", p.display()))
        })?;
        if meta.file_type().is_symlink() {
            return Err(ErroRede::Invalido(
                "recusado: o caminho do workspace é um link simbólico".into(),
            ));
        }
        if !meta.is_dir() {
            return Err(ErroRede::Invalido(
                "recusado: o caminho do workspace não é um diretório".into(),
            ));
        }
        if !workspace::banco_da(caminho).exists() && !p.join("itens").is_dir() {
            return Err(ErroRede::Invalido(format!(
                "recusado: '{}' não contém atelier.db nem itens/",
                p.display()
            )));
        }
    }
    Ok(())
}

pub(super) fn eh_workspace_somente_local(caminho_workspace: &str) -> bool {
    let arq = workspace::banco_da(caminho_workspace);
    if !arq.exists() {
        return false;
    }
    let Ok(conn) = Connection::open_with_flags(
        &arq,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return false;
    };
    let val: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = ?1",
            [CHAVE_META_SOMENTE_LOCAL],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    val.as_deref().map(str::trim) == Some("1")
}

fn marcar_workspace_somente_local(
    caminho_workspace: &str,
    dev: &DeviceLocal,
    somente_local: bool,
) -> ResRede<()> {
    let arq = workspace::banco_da(caminho_workspace);
    if !arq.exists() {
        return Ok(());
    }
    let conn = crate::db::abrir_conexao_sync(&arq, dev)?;
    let valor = if somente_local { "1" } else { "0" };
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES (?1, ?2)
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        rusqlite::params![CHAVE_META_SOMENTE_LOCAL, valor],
    )?;
    Ok(())
}

/// Eventos `acao == "rede"` que mudam o `EstadoRedeUi` e invalidam o cache de `GET /api/rede/estado`.
/// Só o progresso de transferência e o streaming de conversa ficam de fora: são rajadas que não
/// alteram o estado estrutural (o TTL de 1s cobre os contadores de carga).
fn evento_invalida_estado_ui(ev: &Value) -> bool {
    if ev.get("acao").and_then(Value::as_str) != Some("rede") {
        return false;
    }
    !matches!(
        ev.get("evento").and_then(Value::as_str),
        Some("arquivo_progresso" | "conversa_streaming")
    )
}

/// Resultado da leitura somente-leitura do `bancada_id` de um workspace no disco,
/// diferenciando ausência real de erro transitório do SQLite (`Busy`/`Locked`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LeituraWorkspaceId {
    Encontrado(String),
    Ausente,
    ErroTransitorio(String),
}

fn erro_sqlite_transitorio(e: &rusqlite::Error) -> bool {
    match e {
        rusqlite::Error::SqliteFailure(err, _) => matches!(
            err.code,
            rusqlite::ErrorCode::DatabaseBusy
                | rusqlite::ErrorCode::DatabaseLocked
                | rusqlite::ErrorCode::OperationInterrupted
                | rusqlite::ErrorCode::SystemIoFailure
        ),
        _ => false,
    }
}

pub(super) fn ler_workspace_id_com_status(caminho_workspace: &str) -> LeituraWorkspaceId {
    let arq = workspace::banco_da(caminho_workspace);
    if !arq.exists() {
        return LeituraWorkspaceId::Ausente;
    }
    let conn = match Connection::open_with_flags(
        &arq,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(c) => c,
        Err(e) if erro_sqlite_transitorio(&e) => {
            return LeituraWorkspaceId::ErroTransitorio(e.to_string());
        }
        Err(_) => return LeituraWorkspaceId::Ausente,
    };
    let _ = conn.busy_timeout(Duration::from_millis(500));
    match conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
    {
        Ok(Some(s)) => {
            let limpo = s.trim();
            if limpo.is_empty() {
                LeituraWorkspaceId::Ausente
            } else {
                LeituraWorkspaceId::Encontrado(limpo.to_string())
            }
        }
        Ok(None) => LeituraWorkspaceId::Ausente,
        Err(e) if erro_sqlite_transitorio(&e) => {
            LeituraWorkspaceId::ErroTransitorio(e.to_string())
        }
        Err(_) => LeituraWorkspaceId::Ausente,
    }
}

pub(super) fn ler_workspace_id_existente(caminho_workspace: &str) -> Option<String> {
    match ler_workspace_id_com_status(caminho_workspace) {
        LeituraWorkspaceId::Encontrado(id) => Some(id),
        LeituraWorkspaceId::Ausente | LeituraWorkspaceId::ErroTransitorio(_) => None,
    }
}

fn obter_ou_garantir_workspace_id(
    caminho_workspace: &str,
    dev: &DeviceLocal,
) -> ResRede<Option<String>> {
    if let Some(id) = ler_workspace_id_existente(caminho_workspace) {
        return Ok(Some(id));
    }
    let arq = workspace::banco_da(caminho_workspace);
    if !arq.exists() {
        return Ok(None);
    }
    // Banco legado ainda sem backfill: abre com device explícito (nunca toca ATELIER_HOME!).
    let conn = crate::db::abrir_com_device(&arq, dev)?;
    let id: Option<String> = conn
        .query_row(
            "SELECT valor FROM sync_meta WHERE chave = 'bancada_id'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
}

fn inicializar_banco_com_workspace_id(
    caminho_workspace: &str,
    workspace_id: &str,
    dev: &DeviceLocal,
) -> ResRede<()> {
    let arq = workspace::banco_da(caminho_workspace);
    let conn = crate::db::abrir_com_device(&arq, dev)?;
    let tem_ops: i64 = conn.query_row("SELECT COUNT(*) FROM sync_ops", [], |r| r.get(0))?;
    let tem_itens: i64 = conn.query_row("SELECT COUNT(*) FROM itens", [], |r| r.get(0))?;
    if tem_ops == 0 && tem_itens == 0 {
        // Bancada recém-criada para replicar da rede: remove o seed genérico da migration local
        // para evitar duplicatas (`Status (2)`) quando o schema canônico chegar da rede.
        conn.execute_batch(
            "DELETE FROM tipo_propriedades;
             DELETE FROM modelos;
             DELETE FROM visoes;
             DELETE FROM propriedades;
             DELETE FROM tipos;",
        )?;
    }
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', ?1)
         ON CONFLICT(chave) DO UPDATE SET valor = excluded.valor",
        [workspace_id],
    )?;
    conn.execute(
        "INSERT INTO sync_meta (chave, valor) VALUES ('sync_bootstrap_feito', '1')
         ON CONFLICT(chave) DO UPDATE SET valor = '1'",
        [],
    )?;
    Ok(())
}

fn coletar_agentes_disponiveis(cfg: &Config) -> Vec<String> {
    cfg.preferencias
        .agentes
        .iter()
        .filter(|(_, uso)| uso.terminal || uso.executor || uso.prompt || uso.comando)
        .map(|(id, _)| id.clone())
        .collect()
}

fn detectar_conflitos_workspace(
    locais: &[workspace::Workspace],
    rede: &[WorkspaceCatalogo],
) -> Vec<ConflitoWorkspace> {
    let mut conflitos = Vec::new();
    for br in rede {
        for bl in locais {
            if !bl.nome.eq_ignore_ascii_case(&br.nome) {
                continue;
            }
            let id_local = ler_workspace_id_existente(&bl.caminho);
            if id_local.as_deref() == Some(br.workspace_id.as_str()) {
                continue;
            }
            conflitos.push(ConflitoWorkspace {
                workspace_id: br.workspace_id.clone(),
                nome_rede: br.nome.clone(),
                nome_local: bl.nome.clone(),
                tem_cofre: pasta_tem_cofre(&bl.caminho),
                caminho_local: bl.caminho.clone(),
            });
        }
    }
    conflitos
}

fn inserir_chave_no_anel(
    anel: &mut AnelChavesRede,
    env: &EnvelopeChave,
    chave: [u8; 32],
) -> ResRede<()> {
    match env.tipo_chave {
        TipoChave::Rede => {
            anel.k_rede.insert(env.chave_versao, chave);
        }
        TipoChave::Catalogo => {
            anel.k_catalogo.insert(env.chave_versao, chave);
        }
        TipoChave::Workspace => {
            let bid = env
                .escopo_id
                .strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_WORKSPACE_WIRE)
                .unwrap_or(&env.escopo_id)
                .to_string();
            anel.k_workspace
                .entry(bid)
                .or_default()
                .insert(env.chave_versao, chave);
        }
        TipoChave::CofreSync => {
            let bid = env
                .escopo_id
                .strip_prefix(crate::contratos_v1::ESCOPO_PREFIXO_COFRE_WIRE)
                .unwrap_or(&env.escopo_id)
                .to_string();
            anel.k_cofre_sync
                .entry(bid)
                .or_default()
                .insert(env.chave_versao, chave);
        }
        TipoChave::Canal => {
            let cid = env
                .escopo_id
                .strip_prefix("canal:")
                .unwrap_or(&env.escopo_id)
                .to_string();
            anel.k_canal
                .entry(cid)
                .or_default()
                .insert(env.chave_versao, chave);
        }
    }
    Ok(())
}

fn localizar_dispositivo<'a>(
    estado: &'a EstadoConfianca,
    id_ou_pub: &str,
) -> ResRede<&'a RegistroDispositivo> {
    let alvo = id_ou_pub.trim();
    if alvo.is_empty() {
        return Err(ErroRede::Invalido(
            "informe o device_id ou a chave pública do dispositivo a revogar".into(),
        ));
    }
    if let Some(reg) = estado.dispositivos.values().find(|r| r.device_id == alvo) {
        return Ok(reg);
    }
    if alvo.len() == 64
        && let Ok(bytes) = decodificar_hex(alvo)
        && let Ok(pk) = <[u8; 32]>::try_from(bytes.as_slice())
        && let Some(reg) = estado.dispositivos.get(&pk)
    {
        return Ok(reg);
    }
    Err(ErroRede::Invalido(format!(
        "dispositivo '{alvo}' não encontrado no catálogo da rede"
    )))
}

/// Valida o identificador de canal (`<uuid>` ou `diretorio`): não vazio, até 128 caracteres,
/// apenas ASCII alfanumérico, `-` e `_` (nada de `:` para não forjar outro escopo).
fn validar_id_canal(canal_uuid: &str) -> ResRede<&str> {
    let id = canal_uuid.trim();
    let id = id.strip_prefix(PREFIXO_ESCOPO_CANAL).unwrap_or(id);
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ErroRede::Invalido(format!(
            "identificador de canal inválido: '{canal_uuid}'"
        )));
    }
    Ok(id)
}

/// Admin líder determinístico: o `Par` admin ativo com o menor `seq` de `Delegar` no log.
fn admin_lider_deterministico(
    eventos: &[EventoLogDispositivos],
    estado: &EstadoConfianca,
) -> Option<[u8; 32]> {
    eventos
        .iter()
        .filter(|e| e.tipo == TipoEventoLog::Delegar)
        .filter_map(|e| e.alvo_pub)
        .find(|p| estado.eh_admin_ativo(p))
}

/// Canais cuja versão vigente no log este nó conhece (chave no anel) mas que não têm nenhum
/// envelope vigente (sintoma de revogação por par v0.5.3 com `substituir_envelopes: true`).
/// Sem a chave vigente no anel nada é afirmado (o envelope pode só não ter chegado ainda).
fn canais_sem_envelope_vigente(
    cat: &CatalogoDono,
    estado: &EstadoConfianca,
    anel: &AnelChavesRede,
) -> ResRede<Vec<String>> {
    let mut orfaos = Vec::new();
    for (escopo, &versao) in &estado.chave_versao_vigente {
        let Some(cid) = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL) else {
            continue;
        };
        if anel.k_canal_versao(cid, versao).is_none() {
            continue;
        }
        let tem_vigente = cat
            .listar_envelopes(None, Some(escopo), Some(versao))?
            .iter()
            .any(|e| estado.hashes_envelopes_vigentes.contains(&e.hash_blake3));
        if !tem_vigente {
            orfaos.push(cid.to_string());
        }
    }
    Ok(orfaos)
}

/// CRÍTICO 1.1: o ramo local perdeu a criação concorrente de `K_canal_v1` de `escopo`; descarta a
/// `v1` local e adota a vencedora (envelope vigente para este dispositivo), ou apenas descarta se
/// o vencedor ainda não selou para nós. Devolve `true` se o anel mudou.
fn adotar_k_canal_v1_vencedora(
    cat: &CatalogoDono,
    anel: &mut AnelChavesRede,
    estado_vencedor: &EstadoConfianca,
    escopo: &str,
) -> ResRede<bool> {
    let Some(cid) = escopo.strip_prefix(PREFIXO_ESCOPO_CANAL) else {
        return Ok(false);
    };
    let proprio_x25519 = anel.device_x25519_pub();
    let vencedora = cat
        .listar_envelopes(Some(&proprio_x25519), Some(escopo), Some(1))?
        .into_iter()
        .find(|e| {
            e.tipo_chave == TipoChave::Canal
                && estado_vencedor.hashes_envelopes_vigentes.contains(&e.hash_blake3)
        });
    match vencedora {
        Some(env) => {
            let chave = abrir_envelope_chave(&anel.device_x25519_priv, &env)?;
            let bytes = *chave.as_bytes();
            let anterior = anel
                .k_canal
                .entry(cid.to_string())
                .or_default()
                .insert(1, bytes);
            Ok(anterior != Some(bytes))
        }
        None => {
            let mut mudou = false;
            if let Some(mapa) = anel.k_canal.get_mut(cid) {
                mudou = mapa.remove(&1).is_some();
                if mapa.is_empty() {
                    anel.k_canal.remove(cid);
                }
            }
            Ok(mudou)
        }
    }
}

fn prox_versao(
    estado: &EstadoConfianca,
    mapa: &BTreeMap<u32, [u8; 32]>,
    escopo: &str,
) -> ResRede<u32> {
    let v_log = estado.chave_versao_vigente.get(escopo).copied().unwrap_or(0);
    let v_anel = mapa.keys().next_back().copied().unwrap_or(0);
    v_log
        .max(v_anel)
        .checked_add(1)
        .ok_or_else(|| ErroRede::FormatoInvalido(format!("estouro de chave_versao em '{escopo}'")))
}

fn prox_versao_escopo(
    estado: &EstadoConfianca,
    mapa: Option<&BTreeMap<u32, [u8; 32]>>,
    escopo: &str,
) -> ResRede<u32> {
    let v_log = estado.chave_versao_vigente.get(escopo).copied().unwrap_or(0);
    let v_anel = mapa
        .and_then(|m| m.keys().next_back().copied())
        .unwrap_or(0);
    v_log
        .max(v_anel)
        .checked_add(1)
        .ok_or_else(|| ErroRede::FormatoInvalido(format!("estouro de chave_versao em '{escopo}'")))
}

#[allow(clippy::too_many_arguments)]
fn selar_para_destinatarios(
    destino: &mut Vec<EnvelopeChave>,
    escopo_id: &str,
    chave_versao: u32,
    tipo_chave: TipoChave,
    chave: &[u8; 32],
    r_pub: &[u8; 32],
    sobreviventes: &[RegistroDispositivo],
    filtro: impl Fn(&RegistroDispositivo) -> bool,
) -> ResRede<()> {
    // Sempre sela para R_pub (recuperação via semente offline).
    destino.push(criar_envelope_chave(
        escopo_id,
        chave_versao,
        tipo_chave,
        r_pub,
        chave,
    )?);

    let mut vistos = BTreeSet::new();
    vistos.insert(*r_pub);

    for reg in sobreviventes {
        if !filtro(reg) {
            continue;
        }
        if vistos.insert(reg.x25519_pub) {
            destino.push(criar_envelope_chave(
                escopo_id,
                chave_versao,
                tipo_chave,
                &reg.x25519_pub,
                chave,
            )?);
        }
    }
    Ok(())
}

fn iniciar_descoberta_se_elegivel(
    k_rede: ChaveSimetrica,
    enderecos_ouvintes: &[SocketAddr],
    filtro: Arc<Mutex<FiltroAntiReplay>>,
    gerente: Weak<RedeGerente>,
    mut parar_rx: watch::Receiver<bool>,
) -> (Option<ServicoDescoberta>, Option<JoinHandle<()>>) {
    let mut ipv4_privadas: Vec<Ipv4Addr> = Vec::new();
    let mut porta_tcp = 0u16;
    for addr in enderecos_ouvintes {
        if let IpAddr::V4(v4) = addr.ip()
            && classificar_ip_privado(IpAddr::V4(v4)).is_some()
        {
            if !ipv4_privadas.contains(&v4) {
                ipv4_privadas.push(v4);
            }
            if porta_tcp == 0 {
                porta_tcp = addr.port();
            }
        }
    }
    if ipv4_privadas.is_empty() || porta_tcp == 0 {
        return (None, None);
    }

    let cfg = ConfigDescoberta::padrao(k_rede, porta_tcp, ipv4_privadas);
    match ServicoDescoberta::iniciar_com_filtro(cfg, filtro) {
        Ok((serv, mut rx)) => {
            let h = tokio::spawn(async move {
                let mut cooldowns: HashMap<SocketAddr, Instant> = HashMap::new();
                loop {
                    let par = tokio::select! {
                        _ = parar_rx.changed() => {
                            if *parar_rx.borrow() {
                                break;
                            }
                            continue;
                        }
                        rec = rx.recv() => match rec {
                            Some(p) => p,
                            None => break,
                        }
                    };
                    let Some(g) = gerente.upgrade() else {
                        break;
                    };
                    if !g.reconexao_automatica {
                        continue;
                    }
                    let proprios = g.enderecos_ouvintes();
                    if prioridade_endereco_candidato(
                        par.endereco_tcp,
                        &proprios,
                        g.permitir_loopback_teste,
                    )
                    .is_none()
                    {
                        continue;
                    }

                    // Anúncio UDP válido de outro nó na rede: limpa backoff do discador periódico.
                    g.reconexao_reset_notify.notify_one();

                    let agora = Instant::now();
                    if cooldowns.len() > 256 {
                        cooldowns.retain(|_, inst| agora.duration_since(*inst) < COOLDOWN_DESCOBERTA_UDP);
                    }
                    if cooldowns
                        .get(&par.endereco_tcp)
                        .is_some_and(|inst| agora.duration_since(*inst) < COOLDOWN_DESCOBERTA_UDP)
                    {
                        continue;
                    }
                    if g.tem_conexao_urgente_para_addr(par.endereco_tcp) {
                        continue;
                    }
                    let g_chk = Arc::clone(&g);
                    let todos_online = tokio::task::spawn_blocking(move || {
                        g_chk.todos_pares_ativos_online()
                    })
                    .await
                    .unwrap_or(false);
                    if todos_online {
                        continue;
                    }

                    cooldowns.insert(par.endereco_tcp, agora);
                    let g_dial = Arc::clone(&g);
                    let addr = par.endereco_tcp;
                    let mut parar_dial = parar_rx.clone();
                    tokio::spawn(async move {
                        let res = tokio::select! {
                            _ = parar_dial.changed() => return,
                            r = tokio::time::timeout(
                                TIMEOUT_DISCAR_DESCOBERTA_UDP,
                                g_dial.conectar_e_registrar_par(addr, CanalTransporte::Urgente),
                            ) => r,
                        };
                        if let Ok(Ok(info)) = res {
                            let g_ap = Arc::clone(&g_dial);
                            let _ = tokio::task::spawn_blocking(move || {
                                g_ap.aprender_enderecos_par_por_pub(
                                    &info.par_pub,
                                    &[addr.to_string()],
                                );
                            })
                            .await;
                        }
                    });
                }
            });
            (Some(serv), Some(h))
        }
        Err(e) => {
            eprintln!("atelier: descoberta UDP cega não iniciou (TCP segue ativo): {e}");
            (None, None)
        }
    }
}

/// Prioridade de discagem para um endereço candidato:
/// `0` = LAN IPv4, `1` = Tailscale/CGNAT IPv4 (`100.64.0.0/10`), `2` = IPv6 LAN (`fc00::/7`),
/// `3` = IPv6 Tailscale (`fd7a:115c:a1e0::/48`), `4` = loopback (somente em modo teste).
/// Retorna `None` para IPs públicos, inválidos, `fe80::`, porta 0 ou endereços do próprio nó.
fn prioridade_endereco_candidato(
    addr: SocketAddr,
    proprios_ouvintes: &[SocketAddr],
    permitir_loopback: bool,
) -> Option<u8> {
    if addr.port() == 0 {
        return None;
    }
    let ip = addr.ip();
    if ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    if proprios_ouvintes.contains(&addr) {
        return None;
    }
    match ip {
        IpAddr::V4(_) => match classificar_ip_privado(ip) {
            Some("lan") => Some(0),
            Some("cgnat") | Some("tailscale") => Some(1),
            _ if permitir_loopback && ip.is_loopback() => Some(4),
            _ => None,
        },
        IpAddr::V6(_) => match classificar_ip_privado(ip) {
            Some("lan") => Some(2),
            Some("tailscale") => Some(3),
            _ if permitir_loopback && ip.is_loopback() => Some(4),
            _ => None,
        },
    }
}

fn filtrar_e_deduplicar_enderecos_par(
    brutos: &[String],
    proprios_ouvintes: &[SocketAddr],
    permitir_loopback: bool,
) -> Vec<String> {
    let mut out = Vec::new();
    for s in brutos {
        let Ok(addr) = s.trim().parse::<SocketAddr>() else {
            continue;
        };
        if prioridade_endereco_candidato(addr, proprios_ouvintes, permitir_loopback).is_none() {
            continue;
        }
        let canon = addr.to_string();
        if !out.contains(&canon) {
            out.push(canon);
            if out.len() >= LIMITE_ENDERECOS_POR_PAR {
                break;
            }
        }
    }
    out
}

/// Mescla `novos` (já validados e deduplicados) em `destino` sem duplicatas, mantendo os recém-aprendidos
/// na frente e respeitando o teto [`LIMITE_ENDERECOS_POR_PAR`]. Retorna `true` se `destino` mudou.
fn mesclar_enderecos_deduplicados(destino: &mut Vec<String>, novos: &[String]) -> bool {
    let mut limpos: Vec<String> = Vec::with_capacity(LIMITE_ENDERECOS_POR_PAR);
    let mut tem_inedito = false;
    for s in novos {
        if !destino.contains(s) {
            tem_inedito = true;
            if !limpos.contains(s) && limpos.len() < LIMITE_ENDERECOS_POR_PAR {
                limpos.push(s.clone());
            }
        }
    }
    // Também limpa eventuais duplicatas pré-existentes em `destino`.
    for s in destino.iter() {
        if !limpos.contains(s) && limpos.len() < LIMITE_ENDERECOS_POR_PAR {
            limpos.push(s.clone());
        }
    }
    if !tem_inedito && limpos == *destino {
        return false;
    }
    *destino = limpos;
    true
}

fn ordenar_enderecos_candidatos(
    brutos: &[String],
    proprios_ouvintes: &[SocketAddr],
    permitir_loopback: bool,
) -> Vec<SocketAddr> {
    let mut vistos: Vec<(u8, SocketAddr)> = Vec::new();
    for s in brutos {
        let Ok(addr) = s.trim().parse::<SocketAddr>() else {
            continue;
        };
        let Some(prio) =
            prioridade_endereco_candidato(addr, proprios_ouvintes, permitir_loopback)
        else {
            continue;
        };
        if !vistos.iter().any(|(_, a)| *a == addr) {
            vistos.push((prio, addr));
        }
    }
    vistos.sort_by_key(|(prio, _)| *prio);
    vistos.into_iter().map(|(_, a)| a).collect()
}

impl RedeGerente {
    fn coletar_meus_enderecos_anunciaveis(&self) -> Vec<String> {
        let mut out = Vec::new();
        for addr in self.enderecos_ouvintes() {
            if addr.port() == 0 {
                continue;
            }
            let ip = addr.ip();
            if ip.is_unspecified() || ip.is_multicast() {
                continue;
            }
            let permitido = classificar_ip_privado(ip).is_some()
                || (self.permitir_loopback_teste && ip.is_loopback());
            if !permitido {
                continue;
            }
            let s = addr.to_string();
            if !out.contains(&s) {
                out.push(s);
                if out.len() >= LIMITE_ENDERECOS_POR_PAR {
                    break;
                }
            }
        }
        out
    }

    fn tem_conexao_urgente_para_addr(&self, addr: SocketAddr) -> bool {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        mapa.values().any(|lista| {
            lista
                .iter()
                .any(|c| c.canal == CanalTransporte::Urgente && c.peer_addr == addr)
        })
    }

    fn tem_conexao_urgente_para_par(&self, par_pub: &[u8; 32]) -> bool {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        mapa.get(par_pub)
            .is_some_and(|lista| lista.iter().any(|c| c.canal == CanalTransporte::Urgente))
    }

    fn todos_pares_ativos_online(&self) -> bool {
        let Ok(cat) = CatalogoDono::abrir(&self.caminho_catalogo()) else {
            return false;
        };
        let Ok(estado) = cat.reconstruir_estado_atual() else {
            return false;
        };
        let proprio_pub = *self
            .proprio_pub_cache
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        for (pk, reg) in &estado.dispositivos {
            if proprio_pub == Some(*pk) {
                continue;
            }
            if reg.status != EstadoDispositivo::Ativo
                || estado.revogados.contains(pk)
                || reg.papel == PapelDispositivo::Librarian
            {
                continue;
            }
            let online = mapa.get(pk).is_some_and(|lista| {
                lista
                    .iter()
                    .any(|c| c.canal == CanalTransporte::Urgente && !c.somente_renovacao)
            });
            if !online {
                return false;
            }
        }
        true
    }

    fn aprender_enderecos_par_por_pub(&self, par_pub: &[u8; 32], novos: &[String]) -> bool {
        let Ok(mut cat) = CatalogoDono::abrir(&self.caminho_catalogo()) else {
            return false;
        };
        let Ok(Some(reg)) = cat.obter_dispositivo(par_pub) else {
            return false;
        };
        if reg.status != EstadoDispositivo::Ativo {
            return false;
        }
        self.aprender_enderecos_par(&reg.device_id, par_pub, novos, Some(&mut cat))
    }

    fn aprender_enderecos_par(
        &self,
        device_id: &str,
        par_pub: &[u8; 32],
        novos: &[String],
        cat_opt: Option<&mut CatalogoDono>,
    ) -> bool {
        let proprios = self.enderecos_ouvintes();
        let validos =
            filtrar_e_deduplicar_enderecos_par(novos, &proprios, self.permitir_loopback_teste);
        if validos.is_empty() {
            return false;
        }

        // Atualiza `enderecos_escuta_par` se ainda não houver um endereço registrado para carga.
        let candidatos_ord =
            ordenar_enderecos_candidatos(&validos, &proprios, self.permitir_loopback_teste);
        if let Some(&melhor) = candidatos_ord.first() {
            self.enderecos_escuta_par
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(*par_pub)
                .or_insert(melhor);
        }

        let mut mudou = false;
        let (cfg_arc, caminho_cfg) = self.estado_cfg_atual();
        let mesmo_arc = Arc::ptr_eq(&self.cfg, &cfg_arc);
        {
            let mut cfg = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            let lista = cfg
                .preferencias
                .rede
                .enderecos_pares
                .entry(device_id.to_string())
                .or_default();
            if mesclar_enderecos_deduplicados(lista, &validos) {
                mudou = true;
            }
            if mudou && mesmo_arc {
                if let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg) {
                    eprintln!("atelier: falha ao persistir enderecos_pares em config.toml: {e}");
                }
            }
        }
        if !mesmo_arc {
            let mut cfg_est = cfg_arc.write().unwrap_or_else(|e| e.into_inner());
            let lista = cfg_est
                .preferencias
                .rede
                .enderecos_pares
                .entry(device_id.to_string())
                .or_default();
            if mesclar_enderecos_deduplicados(lista, &validos) {
                mudou = true;
            }
            if mudou {
                if let Err(e) = workspace::salvar_em(&caminho_cfg, &cfg_est) {
                    eprintln!("atelier: falha ao persistir enderecos_pares em config.toml: {e}");
                }
            }
        }

        if let Some(cat) = cat_opt
            && let Ok(Some(reg)) = cat.obter_dispositivo(par_pub)
        {
            let mut ends_cat = reg.enderecos;
            if mesclar_enderecos_deduplicados(&mut ends_cat, &validos) {
                let _ = cat.atualizar_contato_dispositivo(par_pub, &ends_cat, &crate::db::agora());
            }
        }

        mudou
    }

    fn iniciar_tarefa_reconexao(
        self: &Arc<Self>,
        mut parar_rx: watch::Receiver<bool>,
    ) -> JoinHandle<()> {
        let gerente = Arc::clone(self);
        let reset_notify = Arc::clone(&self.reconexao_reset_notify);
        tokio::spawn(async move {
            let mut backoff_por_par: HashMap<[u8; 32], (u32, Instant)> = HashMap::new();

            // Primeira rodada rápida (~250ms) logo após subir ouvintes.
            tokio::select! {
                _ = parar_rx.changed() => {
                    if *parar_rx.borrow() {
                        return;
                    }
                }
                _ = tokio::time::sleep(ATRASO_INICIAL_RECONEXAO) => {}
                _ = reset_notify.notified() => {}
            }

            loop {
                if *parar_rx.borrow() {
                    break;
                }
                gerente
                    .executar_rodada_reconexao(&mut parar_rx, &mut backoff_por_par)
                    .await;
                if *parar_rx.borrow() {
                    break;
                }
                tokio::select! {
                    _ = parar_rx.changed() => {
                        if *parar_rx.borrow() {
                            break;
                        }
                    }
                    _ = reset_notify.notified() => {
                        backoff_por_par.clear();
                    }
                    _ = tokio::time::sleep(INTERVALO_LOOP_RECONEXAO) => {}
                }
            }
        })
    }

    fn coletar_alvos_reconexao_sync(&self) -> Vec<([u8; 32], Vec<SocketAddr>)> {
        let Ok(cat) = CatalogoDono::abrir(&self.caminho_catalogo()) else {
            return Vec::new();
        };
        let Ok(estado) = cat.reconstruir_estado_atual() else {
            return Vec::new();
        };
        let registros_cat = cat.listar_dispositivos().unwrap_or_default();
        let enderecos_cat: HashMap<[u8; 32], Vec<String>> = registros_cat
            .into_iter()
            .map(|r| (r.device_pub, r.enderecos))
            .collect();

        let proprio_pub = *self
            .proprio_pub_cache
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let proprios_ouvintes = self.enderecos_ouvintes();

        let enderecos_pares_cfg: BTreeMap<String, Vec<String>> = {
            let (cfg_arc, _) = self.estado_cfg_atual();
            let mut mapa = cfg_arc
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .preferencias
                .rede
                .enderecos_pares
                .clone();
            if !Arc::ptr_eq(&self.cfg, &cfg_arc) {
                let cfg_self = self.cfg.read().unwrap_or_else(|e| e.into_inner());
                for (dev_id, lista) in &cfg_self.preferencias.rede.enderecos_pares {
                    let ent = mapa.entry(dev_id.clone()).or_default();
                    for e in lista {
                        if !ent.contains(e) {
                            ent.push(e.clone());
                        }
                    }
                }
            }
            mapa
        };

        let ja_conectados_urgente: HashSet<[u8; 32]> = {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            mapa.iter()
                .filter_map(|(&pk, lista)| {
                    lista
                        .iter()
                        .any(|c| c.canal == CanalTransporte::Urgente)
                        .then_some(pk)
                })
                .collect()
        };

        let mut alvos = Vec::new();
        for (pk, reg) in &estado.dispositivos {
            if proprio_pub == Some(*pk) {
                continue;
            }
            if reg.status != EstadoDispositivo::Ativo
                || estado.revogados.contains(pk)
                || reg.papel == PapelDispositivo::Librarian
            {
                continue;
            }
            if ja_conectados_urgente.contains(pk) {
                continue;
            }

            let mut brutos = Vec::new();
            if let Some(lista) = enderecos_pares_cfg.get(&reg.device_id) {
                brutos.extend(lista.iter().cloned());
            }
            if let Some(lista) = enderecos_cat.get(pk) {
                brutos.extend(lista.iter().cloned());
            }
            let candidatos = ordenar_enderecos_candidatos(
                &brutos,
                &proprios_ouvintes,
                self.permitir_loopback_teste,
            );
            if !candidatos.is_empty() {
                alvos.push((*pk, candidatos));
            }
        }
        alvos
    }

    async fn executar_rodada_reconexao(
        self: &Arc<Self>,
        parar_rx: &mut watch::Receiver<bool>,
        backoff_por_par: &mut HashMap<[u8; 32], (u32, Instant)>,
    ) {
        // Limpa backoff de pares que já ficaram online (via entrada ou descoberta UDP).
        {
            let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
            backoff_por_par.retain(|pk, _| {
                !mapa
                    .get(pk)
                    .is_some_and(|l| l.iter().any(|c| c.canal == CanalTransporte::Urgente))
            });
        }

        let g_col = Arc::clone(self);
        let Ok(alvos) =
            tokio::task::spawn_blocking(move || g_col.coletar_alvos_reconexao_sync()).await
        else {
            return;
        };

        for (par_pub, candidatos) in alvos {
            if *parar_rx.borrow() {
                return;
            }
            let agora = Instant::now();
            if backoff_por_par
                .get(&par_pub)
                .is_some_and(|(_, prox)| agora < *prox)
            {
                continue;
            }
            if self.tem_conexao_urgente_para_par(&par_pub) {
                backoff_por_par.remove(&par_pub);
                continue;
            }

            let mut conectou = false;
            for addr in candidatos {
                if *parar_rx.borrow() {
                    return;
                }
                if self.tem_conexao_urgente_para_par(&par_pub) {
                    conectou = true;
                    break;
                }
                let tentativa = tokio::select! {
                    _ = parar_rx.changed() => {
                        if *parar_rx.borrow() {
                            return;
                        }
                        continue;
                    }
                    r = tokio::time::timeout(
                        TIMEOUT_DISCAR_RECONEXAO_ADDR,
                        self.conectar_e_registrar_par(addr, CanalTransporte::Urgente),
                    ) => r,
                };
                match tentativa {
                    Ok(Ok(info)) => {
                        backoff_por_par.remove(&info.par_pub);
                        let g_ap = Arc::clone(self);
                        let _ = tokio::task::spawn_blocking(move || {
                            g_ap.aprender_enderecos_par_por_pub(&info.par_pub, &[addr.to_string()]);
                        })
                        .await;
                        if info.par_pub == par_pub {
                            conectou = true;
                            break;
                        }
                    }
                    Ok(Err(e)) if chaveiro_trancado(&e) => {
                        return;
                    }
                    Ok(Err(_)) | Err(_) => {}
                }
            }

            if conectou || self.tem_conexao_urgente_para_par(&par_pub) {
                backoff_por_par.remove(&par_pub);
            } else {
                let falhas = backoff_por_par
                    .get(&par_pub)
                    .map(|(n, _)| n.saturating_add(1))
                    .unwrap_or(1);
                let espera_secs = match falhas {
                    0 | 1 => 5,
                    2 => 10,
                    3 => 20,
                    _ => 30,
                };
                backoff_por_par.insert(
                    par_pub,
                    (falhas, Instant::now() + Duration::from_secs(espera_secs)),
                );
            }
        }
    }
}

/// Lista exclusivamente os nomes dos segredos existentes nos cofres locais (nunca os valores!).
fn coletar_segredos_para_trocar(workspaces: &[workspace::Workspace]) -> Vec<SegredosParaTrocar> {
    let mut saida = Vec::new();
    for b in workspaces {
        let arq_cofre = Path::new(&b.caminho).join(crate::cofre::ARQUIVO);
        if !arq_cofre.exists() {
            continue;
        }
        let Ok(lista) = crate::cofre::listar(&b.caminho, None, None) else {
            continue;
        };
        if lista.is_empty() {
            continue;
        }
        let nomes: Vec<String> = lista.into_iter().map(|s| s.nome).collect();
        saida.push(SegredosParaTrocar {
            workspace: b.nome.clone(),
            workspace_id: ler_workspace_id_existente(&b.caminho),
            nomes,
        });
    }
    saida
}

fn mensagem_erro_inicializacao(e: &ErroRede) -> String {
    if chaveiro_trancado(e) {
        AVISO_CHAVEIRO_TRANCADO.to_string()
    } else {
        e.to_string()
    }
}

fn parse_socket_addr(s: &str) -> ResRede<SocketAddr> {
    s.parse::<SocketAddr>().map_err(|_| {
        ErroRede::FormatoInvalido(format!(
            "endereço inválido '{s}': informe no formato IP:porta (ex.: 192.168.1.10:7478)"
        ))
    })
}

/// Próxima pasta livre em `base_dir` (só para destinos que não são workspaces novos, como
/// `bancadas-arquivadas/`; workspace novo usa [`bancada::proximo_caminho_livre_em`]).
fn proximo_caminho_livre(base_dir: &Path, nome_base: &str) -> PathBuf {
    let candidato = base_dir.join(nome_base);
    if !candidato.exists() {
        return candidato;
    }
    for n in 2..10_000 {
        let c = base_dir.join(format!("{nome_base}-{n}"));
        if !c.exists() {
            return c;
        }
    }
    base_dir.join(format!("{nome_base}-{}", Uuid::new_v4()))
}

// ---------- Portal Remoto de Tela/Janela (#150, Fatia 1A) ----------

/// Pedido de `POST /api/rede/tela/abrir`: abrir a tela de um `Par` da rede.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ReqAbrirTela {
    /// `device_id` do `Par` hospedeiro.
    pub device_id: String,
    #[serde(default)]
    pub monitor_id: Option<String>,
    /// `0`/ausente = sem redução.
    #[serde(default)]
    pub largura_max: Option<u16>,
    #[serde(default)]
    pub fps_max: Option<u8>,
    /// Endereço explícito (`ip:porta`); sem ele, usa os endereços conhecidos do par.
    #[serde(default)]
    pub endereco: Option<String>,
}

/// Visão do Portal de Tela para `GET /api/rede/tela/config`.
#[derive(Clone, Debug, Serialize)]
pub struct EstadoPortalTelaUi {
    #[serde(flatten)]
    pub config: EstadoConfigTela,
    pub controle_remoto_bloqueado: bool,
    /// Companions ativos da rede e a chave P-256 (biométrica) já fixada de cada um, para o Paulo conferir.
    pub companions: Vec<CompanionTelaUi>,
}

/// Um Companion na configuração do Portal de Tela.
#[derive(Clone, Debug, Serialize)]
pub struct CompanionTelaUi {
    pub device_id: String,
    pub nome: String,
    /// Fingerprint curto (SHA-256) da chave P-256 fixada; `None` = ainda sem chave: o Companion só pode `Somente ver`.
    pub chave_p256_fingerprint: Option<String>,
    /// Arquivo de chaves fixadas ilegível/corrompido (fail-closed: nenhuma elevação até resolver).
    pub erro_chave: Option<String>,
}

impl AmbienteHospedeiroTela for RedeGerente {
    fn controle_remoto_bloqueado(&self) -> bool {
        self.cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .preferencias
            .rede
            .controle_remoto_bloqueado
    }

    fn revalidar_peer(&self, device_pub: &[u8; 32]) -> Result<(), String> {
        self.carregar_contexto_par_rpc_sync(device_pub).map(|_| ()).map_err(|e| e.to_string())
    }

    fn chave_p256_pinada(&self, device_pub: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.companion.chave_p256_pinada(device_pub).map_err(|e| e.mensagem.to_string())
    }

    fn emitir(&self, ev: Value) {
        self.emitir_tela(ev);
    }
}

impl RedeGerente {
    /// `device_id` deste dispositivo no log de confiança (o que o Companion assina como hospedeiro).
    fn device_id_no_catalogo(&self, device_pub: &[u8; 32]) -> String {
        CatalogoDono::abrir(&self.caminho_catalogo())
            .ok()
            .and_then(|c| c.obter_dispositivo(device_pub).ok().flatten())
            .map(|r| r.device_id)
            .unwrap_or_else(|| hex_minusculo(device_pub))
    }

    /// Lado hospedeiro de uma conexão `CANAL_TELA`: revalida identidade mTLS + log + dono e entrega ao Portal.
    async fn servir_canal_tela(
        self: Arc<Self>,
        conn: ConexaoAutenticada<tokio_rustls::server::TlsStream<TcpStream>>,
        identidade: &IdentidadeTransporte,
    ) {
        if conn.somente_renovacao {
            return;
        }
        let par_pub = conn.par_pub;
        let papel_atestado = conn.par_atestado.papel;
        let dono_peer = conn.par_atestado.dono_id.clone();
        let proprio_pub = identidade.device_pub();
        let dono_proprio = identidade.atestado.dono_id.clone();
        let g = Arc::clone(&self);
        let ctx = tokio::task::spawn_blocking(move || {
            let reg = g.carregar_contexto_par_rpc_sync(&par_pub).map(|(r, _, _)| r);
            (reg, g.device_id_no_catalogo(&proprio_pub))
        })
        .await;
        let Ok((Ok(reg), device_id_proprio)) = ctx else {
            return; // revogado/suspenso/desconhecido: fecha sem resposta
        };
        if reg.papel != papel_atestado {
            return;
        }
        let peer = PeerTela {
            device_pub: par_pub,
            device_id: reg.device_id,
            nome: reg.nome,
            papel: reg.papel,
            dono_id: dono_peer,
        };
        let ident = IdentidadeHospedeiro { device_id: device_id_proprio, dono_id: dono_proprio };
        let portal = Arc::clone(&self.portal_tela);
        let amb: Arc<dyn AmbienteHospedeiroTela> = self;
        tokio::spawn(portal.atender_hospedeiro(amb, ident, peer, conn.into_inner()));
    }

    /// Configuração do Portal de Tela (com aviso quando caiu fechado por selo inválido) e o fingerprint da chave
    /// P-256 fixada de cada Companion. **Bloqueante** (disco, chaveiro, catálogo).
    pub fn tela_config(&self) -> EstadoPortalTelaUi {
        let companions = CatalogoDono::abrir(&self.caminho_catalogo())
            .and_then(|c| c.reconstruir_estado_atual())
            .map(|estado| {
                let mut v: Vec<CompanionTelaUi> = estado
                    .dispositivos
                    .values()
                    .filter(|r| {
                        r.papel == PapelDispositivo::Companion
                            && r.status == EstadoDispositivo::Ativo
                            && !estado.revogados.contains(&r.device_pub)
                    })
                    .map(|r| {
                        let (chave_p256_fingerprint, erro_chave) = match self.companion.chave_p256_pinada(&r.device_pub) {
                            Ok(Some(k)) => match super::tela_seguranca::fingerprint_p256(&k) {
                                Ok(f) => (Some(f), None),
                                Err(e) => (None, Some(e)),
                            },
                            Ok(None) => (None, None),
                            Err(e) => (None, Some(e.mensagem.to_string())),
                        };
                        CompanionTelaUi { device_id: r.device_id.clone(), nome: r.nome.clone(), chave_p256_fingerprint, erro_chave }
                    })
                    .collect();
                v.sort_by(|a, b| a.nome.cmp(&b.nome).then_with(|| a.device_id.cmp(&b.device_id)));
                v
            })
            .unwrap_or_default();
        EstadoPortalTelaUi {
            config: self.portal_tela.config(),
            controle_remoto_bloqueado: AmbienteHospedeiroTela::controle_remoto_bloqueado(self),
            companions,
        }
    }

    /// Grava a configuração local selada (desligar derruba as sessões abertas).
    pub fn tela_salvar_config(&self, cfg: ConfigTelaRemota) -> ResRede<EstadoPortalTelaUi> {
        self.portal_tela.salvar_config(cfg)?;
        self.reconciliar_detector_nativo_tela();
        self.emitir_tela(json!({ "acao": "rede", "evento": "tela_config_mudou" }));
        Ok(self.tela_config())
    }

    /// Configuração local do detector de janelas/espera (`tela_detector.json`, nunca sincroniza).
    pub fn config_detector_tela(&self) -> ConfigDetectorTela {
        self.config_detector_tela
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Persiste atomicamente `tela_detector.json`, atualiza o supervisor nativo e devolve a config normalizada.
    pub fn salvar_config_detector_tela(
        &self,
        cfg: ConfigDetectorTela,
    ) -> Result<ConfigDetectorTela, String> {
        let salva = tela_detector::salvar_config(&self.pasta_atelier, &cfg)?;
        *self
            .config_detector_tela
            .write()
            .unwrap_or_else(|e| e.into_inner()) = salva.clone();
        let _ = self.detector_tela_cfg_tx.send(salva.clone());
        self.reconciliar_detector_nativo_tela();
        self.emitir_tela(json!({ "acao": "rede", "evento": "tela_detector_config_mudou" }));
        Ok(salva)
    }

    /// Informa ao detector nativo se há algum turno de agente ativo nesta máquina
    /// (usado em regras com `so_durante_turno_ativo == true`).
    pub fn definir_turno_agente_ativo_detector(&self, ativo: bool) {
        self.turno_ativo_detector.store(ativo, Ordering::Release);
    }

    /// Envia `MensagemRpc::TelaAtencao` pelo `CANAL_URGENTE` para todos os peers `Par` autenticados
    /// conectados (fail-closed: não envia se `ConfigTelaRemota.habilitada != true` ou kill-switch ligado;
    /// nunca envia para `Librarian` nem `Companion`).
    #[allow(clippy::too_many_arguments)]
    pub fn notificar_tela_atencao(
        &self,
        workspace_id: Option<String>,
        conversa_uuid: Option<String>,
        episodio_id: String,
        origem: String,
        resumo: String,
        ativo: bool,
        ttl_segs: u32,
    ) {
        enviar_tela_atencao_para_pares(
            &self.portal_tela,
            &self.cfg,
            &self.conexoes,
            workspace_id,
            conversa_uuid,
            episodio_id,
            origem,
            resumo,
            ativo,
            ttl_segs,
        );
    }

    fn tem_par_urgente_conectado(&self) -> bool {
        let mapa = self.conexoes.lock().unwrap_or_else(|e| e.into_inner());
        mapa.values().any(|lista| {
            lista.iter().any(|c| {
                c.canal == CanalTransporte::Urgente
                    && !c.somente_renovacao
                    && c.papel == PapelDispositivo::Par
            })
        })
    }

    fn parar_detector_nativo_tela(&self) {
        let mut g = self
            .detector_nativo_tela
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(mut det) = g.take() {
            det.parar();
        }
    }

    /// Liga/desliga o detector nativo automaticamente conforme `ConfigTelaRemota.habilitada`,
    /// `ConfigDetectorTela.habilitado`, rede ativa, ausência de kill-switch e ao menos um `Par` conectado.
    /// Zero consumo de CPU/threads quando desligado.
    fn reconciliar_detector_nativo_tela(&self) {
        let (rede_ativa, bloqueado) = {
            let cfg = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                cfg.preferencias.rede.estado == "ativa",
                cfg.preferencias.rede.controle_remoto_bloqueado,
            )
        };
        let det_habilitado = self
            .config_detector_tela
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .habilitado;
        let deve_rodar = rede_ativa
            && !bloqueado
            && det_habilitado
            && self.tem_par_urgente_conectado()
            && {
                let est = self.portal_tela.config();
                est.aviso.is_none() && est.config.habilitada
            };

        let mut guard = self
            .detector_nativo_tela
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !deve_rodar {
            if let Some(mut det) = guard.take() {
                det.parar();
            }
            return;
        }
        if guard.is_some() {
            return;
        }

        let portal = Arc::clone(&self.portal_tela);
        let cfg = Arc::clone(&self.cfg);
        let conexoes = Arc::clone(&self.conexoes);
        let cfg_rx = self.detector_tela_cfg_tx.subscribe();
        let turno = Arc::clone(&self.turno_ativo_detector);

        *guard = DetectorNativoTela::iniciar(cfg_rx, turno, move |sinal: SinalTelaAtencao| {
            enviar_tela_atencao_para_pares(
                &portal,
                &cfg,
                &conexoes,
                sinal.workspace_id,
                sinal.conversa_uuid,
                sinal.episodio_id,
                sinal.origem,
                sinal.resumo,
                sinal.ativo,
                sinal.ttl_segs,
            );
        });
    }

    /// Abre a tela de um `Par` (lado cliente) e devolve `sessao_id` + `ws_token` para o WebSocket local.
    pub async fn tela_abrir_cliente(self: &Arc<Self>, req: ReqAbrirTela) -> ResRede<RespostaAbrirTela> {
        let device_id = req.device_id.trim().to_string();
        if device_id.is_empty() {
            return Err(ErroRede::Invalido("device_id do hospedeiro é obrigatório".into()));
        }
        let fps = req.fps_max.unwrap_or(10);
        let abrir = QuadroTela::Abrir {
            monitor_id: req.monitor_id.clone(),
            largura_max: req.largura_max.unwrap_or(0),
            fps_max: fps,
        };
        // valida o quadro antes de discar (fps fora da faixa etc.)
        abrir.codificar()?;
        let g = Arc::clone(self);
        let alvo = device_id.clone();
        let (reg, enderecos) = tokio::task::spawn_blocking(move || -> ResRede<(RegistroDispositivo, Vec<String>)> {
            let cat = CatalogoDono::abrir(&g.caminho_catalogo())?;
            let estado = cat.reconstruir_estado_atual()?;
            let reg = estado
                .dispositivos
                .values()
                .find(|r| r.device_id == alvo)
                .cloned()
                .ok_or_else(|| ErroRede::Invalido("dispositivo não encontrado na rede".into()))?;
            if estado.revogados.contains(&reg.device_pub) || reg.status != EstadoDispositivo::Ativo {
                return Err(ErroRede::DispositivoRevogado("dispositivo revogado ou inativo".into()));
            }
            Ok((reg.clone(), reg.enderecos))
        })
        .await
        .map_err(|e| ErroRede::Io(format!("falha ao consultar o catálogo: {e}")))??;
        if reg.papel != PapelDispositivo::Par {
            return Err(ErroRede::NaoAutorizado("só a tela de um Par pode ser aberta pelo desktop".into()));
        }
        let mut candidatos: Vec<SocketAddr> = Vec::new();
        if let Some(e) = req.endereco.as_deref() {
            candidatos.push(e.trim().parse().map_err(|_| ErroRede::Invalido("endereço inválido".into()))?);
        }
        if let Some(a) = self.enderecos_escuta_par.lock().unwrap_or_else(|e| e.into_inner()).get(&reg.device_pub) {
            candidatos.push(*a);
        }
        for a in ordenar_enderecos_candidatos(&enderecos, &self.enderecos_ouvintes(), self.permitir_loopback_teste) {
            if !candidatos.contains(&a) {
                candidatos.push(a);
            }
        }
        if candidatos.is_empty() {
            return Err(ErroRede::Transporte("nenhum endereço conhecido para este dispositivo".into()));
        }
        // a ponte é registrada (com id local) ANTES de discar: pausa e revogação a alcançam desde já
        let (ponte_id, mut cancelar) = self.portal_tela.registrar_ponte(reg.device_pub)?;
        let mut ultimo = ErroRede::Transporte("não foi possível conectar".into());
        for addr in candidatos {
            let cancelada = cancelar.borrow().clone();
            if let Some(m) = cancelada {
                ultimo = ErroRede::Invalido(format!("ponte de tela cancelada ({m})"));
                break;
            }
            let conexao = tokio::select! {
                biased;
                _ = cancelar.changed() => {
                    let m = cancelar.borrow().clone().unwrap_or_else(|| "cancelada".into());
                    ultimo = ErroRede::Invalido(format!("ponte de tela cancelada ({m})"));
                    break;
                }
                c = self.conectar_par(addr, CanalTransporte::Tela) => c,
            };
            match conexao {
                Ok(conn) if conn.par_pub == reg.device_pub => {
                    return self
                        .portal_tela
                        .abrir_cliente(ponte_id, cancelar, conn.into_inner(), abrir, reg.device_id.clone(), reg.nome.clone())
                        .await;
                }
                Ok(_) => ultimo = ErroRede::NaoAutorizado("o endereço respondeu com outro dispositivo".into()),
                Err(e) => ultimo = e,
            }
        }
        self.portal_tela.descartar_ponte(&ponte_id);
        Err(ultimo)
    }
}

/// Envia `MensagemRpc::TelaAtencao` pelo `CANAL_URGENTE` estritamente para peers `Par` conectados,
/// respeitando fail-closed de `ConfigTelaRemota.habilitada` e do kill-switch local.
#[allow(clippy::too_many_arguments)]
fn enviar_tela_atencao_para_pares(
    portal_tela: &ServidorTela,
    cfg: &RwLock<Config>,
    conexoes: &Mutex<HashMap<[u8; 32], Vec<ConexaoAtiva>>>,
    workspace_id: Option<String>,
    conversa_uuid: Option<String>,
    episodio_id: String,
    origem: String,
    resumo: String,
    ativo: bool,
    ttl_segs: u32,
) {
    let bloqueado = cfg
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .preferencias
        .rede
        .controle_remoto_bloqueado;
    if bloqueado {
        return;
    }
    let tela_est = portal_tela.config();
    if tela_est.aviso.is_some() || !tela_est.config.habilitada {
        return;
    }

    let ep_id = episodio_id.trim().to_string();
    if !tela_detector::validar_episodio_id(&ep_id) {
        return;
    }
    if !tela_detector::origem_valida(&origem) {
        return;
    }
    let resumo_limpo = tela_detector::sanitizar_resumo(&resumo);
    if ativo && resumo_limpo.is_empty() {
        return;
    }
    let ttl = if ativo {
        ttl_segs.min(MAX_TTL_TELA_ATENCAO_SEGS)
    } else {
        0
    };
    let ws_id = workspace_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().count() <= 128);
    let conv_uuid = conversa_uuid
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().count() <= 128);

    // Envia estritamente para `Par` em `CANAL_URGENTE` (NUNCA para `Librarian` nem `Companion`).
    let senders: Vec<mpsc::Sender<Vec<u8>>> = {
        let mapa = conexoes.lock().unwrap_or_else(|e| e.into_inner());
        mapa.values()
            .filter_map(|lista| {
                lista
                    .iter()
                    .find(|c| {
                        c.canal == CanalTransporte::Urgente
                            && !c.somente_renovacao
                            && c.papel == PapelDispositivo::Par
                    })
                    .map(|c| c.tx_enviar.clone())
            })
            .collect()
    };
    if senders.is_empty() {
        return;
    }

    let msg = MensagemRpc::TelaAtencao {
        workspace_id: ws_id,
        conversa_uuid: conv_uuid,
        episodio_id: ep_id,
        origem,
        resumo: resumo_limpo,
        ativo,
        ttl_segs: ttl,
    };
    let Ok(bytes) = serde_json::to_vec(&msg) else {
        return;
    };
    for tx in senders {
        let _ = tx.try_send(bytes.clone());
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn remocao_local_recusa_as_duas_raizes_de_workspaces() {
        let tmp = PastaTemp::nova("raizes");
        for raiz in ["bancadas", "workspaces"] {
            let p = tmp.0.join(raiz);
            std::fs::create_dir_all(p.join("itens")).unwrap();
            let e = validar_caminho_remocao_local(&tmp.0, &p.to_string_lossy()).unwrap_err();
            assert!(e.to_string().contains("raiz do atelier"), "{raiz}: {e}");
            // com barra final também
            let com_barra = format!("{}/", p.to_string_lossy());
            assert!(validar_caminho_remocao_local(&tmp.0, &com_barra).is_err(), "{raiz}/");
        }
        assert!(validar_caminho_remocao_local(&tmp.0, &tmp.0.to_string_lossy()).is_err());
        // um workspace dentro de qualquer das raízes pode ser removido
        for raiz in ["bancadas", "workspaces"] {
            let w = tmp.0.join(raiz).join("trabalho");
            std::fs::create_dir_all(w.join("itens")).unwrap();
            validar_caminho_remocao_local(&tmp.0, &w.to_string_lossy()).unwrap();
        }
        // no Windows a comparação ignora maiúsculas
        if cfg!(windows) {
            let maiuscula = tmp.0.join("WORKSPACES");
            assert!(validar_caminho_remocao_local(&tmp.0, &maiuscula.to_string_lossy()).is_err());
        }
    }
    use crate::workspace::Workspace;
    use crate::rede::chaveiro::{ChaveiroIndisponivelSimulado, ChaveiroMemoria};

    struct PastaTemp(PathBuf);
    impl PastaTemp {
        fn nova(prefixo: &str) -> Self {
            let p = std::env::temp_dir().join(format!("atelier-ger-{prefixo}-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for PastaTemp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn revogacao_lista_apenas_nomes_de_segredos_sem_expor_valores() {
        let tmp_a = PastaTemp::nova("cofre-a");
        let tmp_b = PastaTemp::nova("cofre-b");

        let dir_workspace = tmp_a.0.join("bancadas").join("trabalho");
        std::fs::create_dir_all(dir_workspace.join("itens")).unwrap();
        let caminho_b = dir_workspace.to_string_lossy().to_string();

        // Cria banco da bancada com device local explícito (não toca ATELIER_HOME)
        let dev_a = DeviceLocal::carregar_ou_criar_em(&tmp_a.0).unwrap();
        let _conn = crate::db::abrir_com_device(&workspace::banco_da(&caminho_b), &dev_a).unwrap();

        // Cria 2 segredos no cofre local (em #[cfg(test)] cofre usa chave fixa em RAM, sem keyring SO)
        crate::cofre::criar(&caminho_b, "Token Produção", "", "api_token", "SEGREDO-ULTRA-999", None).unwrap();
        crate::cofre::criar(&caminho_b, "Senha Banco", "", "db_pass", "OUTRA-SENHA-777", None).unwrap();

        let mut cfg_a = Config::default();
        cfg_a.workspaces.push(Workspace {
            nome: "Trabalho".into(),
            caminho: caminho_b.clone(),
        });
        let (tx_a, mut rx_a) = broadcast::channel(32);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::new(RwLock::new(cfg_a)),
                tx_a,
            )
            .com_loopback_teste(true),
        );
        no_a.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();

        // Pareia Nó B via QR (com aprovação humana obrigatória no servidor — C3!)
        let dados_pair = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();
        // Confirma que GET /estado NÃO vaza codigo_curto, qr_svg nem qr_payload!
        let st_json = serde_json::to_string(&no_a.estado_atual().unwrap()).unwrap();
        assert!(!st_json.contains(&dados_pair.codigo_curto));
        assert!(!st_json.contains("<svg"));

        let (tx_b, _) = broadcast::channel(32);
        let no_b = Arc::new(
            RedeGerente::novo(
                tmp_b.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::new(RwLock::new(Config::default())),
                tx_b,
            )
            .com_loopback_teste(true),
        );
        let no_b_c = Arc::clone(&no_b);
        let qr_payload = dados_pair.qr_payload.clone();
        let h_entrar = tokio::spawn(async move {
            no_b_c
                .entrar_na_rede(ReqEntrarRede {
                    qr_payload: Some(qr_payload),
                    ..Default::default()
                })
                .await
        });

        // Aguarda pedido de aprovação humana no servidor e aprova!
        let sessao_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                    && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                {
                    assert_eq!(ev.get("metodo").and_then(Value::as_str), Some("qr"));
                    return ev["sessao_id"].as_str().unwrap().to_string();
                }
            }
        })
        .await
        .unwrap();
        no_a.confirmar_sas(&sessao_id, true).unwrap();

        let res_entrar = h_entrar.await.unwrap().unwrap();
        let dev_id_b = match res_entrar {
            ResultadoEntrarRede::Concluido { device_id, .. } => device_id,
            _ => panic!("QR deveria concluir após aprovação humana"),
        };

        // Revoga Nó B e confere que segredos_para_trocar lista só os NOMES, jamais os VALORES!
        let rev = no_a.revogar_dispositivo(&dev_id_b, Some("perdido".into())).await.unwrap();
        let json_rev = serde_json::to_string(&rev).unwrap();
        assert!(json_rev.contains("Token Produção"));
        assert!(json_rev.contains("Senha Banco"));
        assert!(!json_rev.contains("SEGREDO-ULTRA-999"));
        assert!(!json_rev.contains("OUTRA-SENHA-777"));

        no_a.pausar_rede().await.unwrap();
        no_b.pausar_rede().await.unwrap();
    }

    #[tokio::test]
    async fn atualizar_config_rejeita_zero_porta_privilegiada_e_ip_publico() {
        let tmp = PastaTemp::nova("cfg-rejeita");
        let (tx, _) = broadcast::channel(16);
        let g = Arc::new(RedeGerente::novo(
            tmp.0.clone(),
            Arc::new(ChaveiroIndisponivelSimulado::default()),
            Arc::new(RwLock::new(Config::default())),
            tx,
        ));

        assert!(
            g.atualizar_config(AtualizarConfigRede {
                interfaces: Some(vec!["0.0.0.0".into()]),
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert!(
            g.atualizar_config(AtualizarConfigRede {
                interfaces: Some(vec!["::".into()]),
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert!(
            g.atualizar_config(AtualizarConfigRede {
                interfaces: Some(vec!["8.8.8.8".into()]),
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert!(
            g.atualizar_config(AtualizarConfigRede {
                interfaces: Some(vec!["fe80::1".into()]),
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert!(
            g.atualizar_config(AtualizarConfigRede {
                porta: Some(0),
                ..Default::default()
            })
            .await
            .is_err()
        );
        assert!(
            g.atualizar_config(AtualizarConfigRede {
                porta: Some(80),
                ..Default::default()
            })
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn borda1_pausar_e_cancelar_pareamento_entre_delegar_e_ack_revoga_e_rotaciona() {
        let tmp_a = PastaTemp::nova("borda1-a");
        let chaveiro_a = Arc::new(ChaveiroMemoria::novo());
        let (tx_a, mut rx_a) = broadcast::channel(64);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                chaveiro_a.clone(),
                Arc::new(RwLock::new(Config::default())),
                tx_a,
            )
            .com_loopback_teste(true),
        );
        let criado = no_a
            .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let dono_id = criado.dono_id;

        // ---- Cenário 1: `pausar_rede()` entre commit de `Delegar` e `ACK` ----
        let dados_pair1 = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();
        let qr1 = PayloadQrPareamento::from_json(&dados_pair1.qr_payload).unwrap();
        let addr_a: SocketAddr = dados_pair1.enderecos[0].parse().unwrap();

        let anel_cli1 = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        let cli1_pub = anel_cli1.device_ed25519_pub();
        let sol1 = SolicitacaoDelegacao {
            device_id: "dev-orfao-pausar".into(),
            device_pub: cli1_pub,
            x25519_pub: anel_cli1.device_x25519_pub(),
            nome: "Notebook Sem ACK 1".into(),
            papel: PapelDispositivo::Par,
            os: "linux".into(),
            agentes_disponiveis: vec![],
        };

        let (tx_bv1, rx_bv1) = oneshot::channel::<()>();
        let (_tx_segura1, rx_segura1) = oneshot::channel::<()>();
        let h_cli1 = tokio::spawn(async move {
            let mut tx_bv1 = Some(tx_bv1);
            parear_cliente_por_qr_com_confirmacao(
                addr_a,
                &qr1,
                sol1,
                Duration::from_secs(5),
                move |_bv| async move {
                    if let Some(tx) = tx_bv1.take() {
                        let _ = tx.send(());
                    }
                    // Segura antes de devolver Ok (portanto o cliente NÃO envia FrameAckBoasVindas!).
                    let _ = rx_segura1.await;
                    Ok(())
                },
            )
            .await
        });

        // Aguarda aprovação humana no servidor e aprova.
        let sessao1 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                    && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                {
                    return ev["sessao_id"].as_str().unwrap().to_string();
                }
            }
        })
        .await
        .unwrap();
        no_a.confirmar_sas(&sessao1, true).unwrap();

        // Aguarda até o cliente receber PacoteBoasVindas (Delegar JÁ commitado no servidor, ACK ainda não enviado!).
        tokio::time::timeout(Duration::from_secs(5), rx_bv1)
            .await
            .unwrap()
            .unwrap();

        // Confirma que `dev-orfao-pausar` consta Ativo antes de pausar.
        {
            let cat = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
            assert_eq!(
                cat.reconstruir_estado_atual().unwrap().dispositivos[&cli1_pub].status,
                EstadoDispositivo::Ativo
            );
        }

        // Pausa a rede abruptamente entre Delegar e ACK -> deve abortar, revogar e rotacionar!
        no_a.pausar_rede().await.unwrap();
        h_cli1.abort();

        {
            let cat = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
            let st = cat.reconstruir_estado_atual().unwrap();
            assert_eq!(
                st.dispositivos[&cli1_pub].status,
                EstadoDispositivo::Revogado,
                "pausar_rede() entre Delegar e ACK deve revogar o dispositivo órfão"
            );
            assert_eq!(st.chave_versao_vigente.get("rede"), Some(&2));
            assert_eq!(st.chave_versao_vigente.get("catalogo_dono"), Some(&2));
            let anel_a = chaveiro_a.carregar_anel(&dono_id).unwrap().unwrap();
            assert_eq!(anel_a.k_rede_vigente().map(|(v, _)| v), Some(2));
            assert_eq!(anel_a.k_catalogo_vigente().map(|(v, _)| v), Some(2));
        }

        // ---- Cenário 2: `cancelar_pareamento()` entre commit de `Delegar` e `ACK` ----
        no_a.retomar_rede().await.unwrap();
        let dados_pair2 = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();
        let qr2 = PayloadQrPareamento::from_json(&dados_pair2.qr_payload).unwrap();
        let addr_a2: SocketAddr = dados_pair2.enderecos[0].parse().unwrap();

        let anel_cli2 = AnelChavesRede::gerar_novo_dispositivo().unwrap();
        let cli2_pub = anel_cli2.device_ed25519_pub();
        let sol2 = SolicitacaoDelegacao {
            device_id: "dev-orfao-cancelar".into(),
            device_pub: cli2_pub,
            x25519_pub: anel_cli2.device_x25519_pub(),
            nome: "Notebook Sem ACK 2".into(),
            papel: PapelDispositivo::Par,
            os: "linux".into(),
            agentes_disponiveis: vec![],
        };

        let (tx_bv2, rx_bv2) = oneshot::channel::<()>();
        let (_tx_segura2, rx_segura2) = oneshot::channel::<()>();
        let h_cli2 = tokio::spawn(async move {
            let mut tx_bv2 = Some(tx_bv2);
            parear_cliente_por_qr_com_confirmacao(
                addr_a2,
                &qr2,
                sol2,
                Duration::from_secs(5),
                move |_bv| async move {
                    if let Some(tx) = tx_bv2.take() {
                        let _ = tx.send(());
                    }
                    let _ = rx_segura2.await;
                    Ok(())
                },
            )
            .await
        });

        let sessao2 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                    && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                {
                    return ev["sessao_id"].as_str().unwrap().to_string();
                }
            }
        })
        .await
        .unwrap();
        no_a.confirmar_sas(&sessao2, true).unwrap();

        tokio::time::timeout(Duration::from_secs(5), rx_bv2)
            .await
            .unwrap()
            .unwrap();

        // Cancela pareamento entre Delegar e ACK -> dispara revogação + rotação para v3!
        no_a.cancelar_pareamento();
        h_cli2.abort();

        // Aguarda evento `dispositivo_revogado` emitido pela tarefa de revogação automática.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev.get("evento").and_then(Value::as_str) == Some("dispositivo_revogado")
                    && ev.get("device_id").and_then(Value::as_str) == Some("dev-orfao-cancelar")
                {
                    return;
                }
            }
        })
        .await
        .unwrap();

        let cat = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
        let st = cat.reconstruir_estado_atual().unwrap();
        assert_eq!(st.dispositivos[&cli2_pub].status, EstadoDispositivo::Revogado);
        assert_eq!(st.chave_versao_vigente.get("rede"), Some(&3));
        assert_eq!(st.chave_versao_vigente.get("catalogo_dono"), Some(&3));
        let anel_a = chaveiro_a.carregar_anel(&dono_id).unwrap().unwrap();
        assert_eq!(anel_a.k_rede_vigente().map(|(v, _)| v), Some(3));
        assert_eq!(anel_a.k_catalogo_vigente().map(|(v, _)| v), Some(3));

        no_a.pausar_rede().await.unwrap();
    }

    #[tokio::test]
    async fn reautorizar_com_semente_renova_atestado_vencido_e_rejeita_semente_errada() {
        let tmp = PastaTemp::nova("reautorizar-alasca");
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let (tx, mut rx) = broadcast::channel(32);
        let no = Arc::new(
            RedeGerente::novo(
                tmp.0.clone(),
                chaveiro.clone(),
                Arc::new(RwLock::new(Config::default())),
                tx,
            )
            .com_loopback_teste(true),
        );

        let criada = no
            .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let codigo_correto = criada.codigo_recuperacao.as_str().to_string();

        // Simula cenário "12 meses no Alasca": substitui o atestado local por um atestado vencido (> 180d atrás).
        let agora = agora_unix_secs();
        let emitido_antigo = agora - 365 * 86_400;
        let expira_antigo = emitido_antigo + PapelDispositivo::Par.teto_vigencia_segs();
        assert!(expira_antigo < agora);

        {
            let anel = chaveiro
                .carregar_anel(&criada.dono_id)
                .unwrap()
                .unwrap();
            let device_pub = anel.device_ed25519_pub();
            let cat = CatalogoDono::abrir(&no.caminho_catalogo()).unwrap();
            let mut at = cat.obter_atestado(&device_pub).unwrap().unwrap().atestado;
            at.emitido_em = emitido_antigo;
            at.expira_em = expira_antigo;
            let at_json = serde_json::to_string(&at).unwrap();
            let conn = Connection::open(no.caminho_catalogo()).unwrap();
            conn.execute(
                "UPDATE atestados_vigencia SET atestado_json = ?1, emitido_em = ?2, expira_em = ?3 WHERE device_pub = ?4",
                rusqlite::params![&at_json, emitido_antigo, expira_antigo, device_pub.as_slice()],
            )
            .unwrap();
            drop(conn);
            drop(cat);
        }

        let est_antes = no.estado_atual().unwrap();
        let local_antes = est_antes
            .dispositivos
            .iter()
            .find(|d| d.registro.device_id == criada.device_id)
            .unwrap();
        assert!(
            !local_antes.vigencia_valida,
            "atestado vencido deve aparecer como vigencia_valida == false"
        );

        // Semente diferente (válida em checksum, mas de outra rede) deve falhar com SementeInvalida.
        let outra_semente = SementeOffline::gerar().unwrap();
        let codigo_errado = outra_semente.formatar_codigo();
        let err = no
            .reautorizar_com_semente(codigo_errado.as_str())
            .await
            .unwrap_err();
        assert!(
            matches!(err, ErroRede::SementeInvalida(_)),
            "esperava SementeInvalida, obteve {err:?}"
        );

        // Limpa eventos pendentes antes de reautorizar com a semente correta.
        while rx.try_recv().is_ok() {}

        let novo_at = no.reautorizar_com_semente(&codigo_correto).await.unwrap();
        assert_eq!(
            novo_at.expira_em - novo_at.emitido_em,
            PapelDispositivo::Par.teto_vigencia_segs()
        );
        assert!(novo_at.expira_em > agora_unix_secs() + 179 * 86_400);

        let est_depois = no.estado_atual().unwrap();
        let local_depois = est_depois
            .dispositivos
            .iter()
            .find(|d| d.registro.device_id == criada.device_id)
            .unwrap();
        assert!(
            local_depois.vigencia_valida,
            "após reautorizar_com_semente, vigencia_valida deve voltar a true"
        );
        assert_eq!(local_depois.vigencia_expira_em, Some(novo_at.expira_em));

        // Confirma evento `vigencia_renovada` na tela.
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev["acao"], "rede");
        assert_eq!(ev["evento"], "vigencia_renovada");

        // Confirma que a identidade ativa em RAM do runtime também recebeu o novo atestado.
        {
            let rt = no.runtime.lock().await;
            let ativo = rt.as_ref().unwrap();
            let id_ram = ativo.identidade_ativa.read().unwrap();
            assert_eq!(id_ram.atestado.expira_em, novo_at.expira_em);
        }

        no.pausar_rede().await.unwrap();
    }

    #[tokio::test]
    async fn fatia5_passo3_canal_carga_p2_p0_aposentados_e_pre_checar_assumir() {
        let tmp_a = PastaTemp::nova("f5p3-a");
        let tmp_b = PastaTemp::nova("f5p3-b");

        // Cria uma bancada em A antes de criar a rede
        let pasta_banc_a = tmp_a.0.join("bancadas/trabalho");
        std::fs::create_dir_all(pasta_banc_a.join("itens")).unwrap();
        let dev_a = DeviceLocal::carregar_ou_criar_em(&tmp_a.0).unwrap();
        {
            let conn_a = crate::db::abrir_com_device(
                &workspace::banco_da(&pasta_banc_a.to_string_lossy()),
                &dev_a,
            )
            .unwrap();
            drop(conn_a);
        }

        let mut cfg_a = Config::default();
        cfg_a.workspaces.push(workspace::Workspace {
            nome: "Trabalho".into(),
            caminho: pasta_banc_a.to_string_lossy().to_string(),
        });

        let chaveiro_a = Arc::new(ChaveiroMemoria::novo());
        let (tx_a, mut rx_a) = broadcast::channel(128);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                chaveiro_a,
                Arc::new(RwLock::new(cfg_a)),
                tx_a,
            )
            .com_loopback_teste(true),
        );
        no_a.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let addr_a = no_a.enderecos_ouvintes()[0];

        // Pareia B via QR
        let dados_qr = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();

        let chaveiro_b = Arc::new(ChaveiroMemoria::novo());
        let (tx_b, _rx_b) = broadcast::channel(128);
        let no_b = Arc::new(
            RedeGerente::novo(
                tmp_b.0.clone(),
                chaveiro_b,
                Arc::new(RwLock::new(Config::default())),
                tx_b,
            )
            .com_loopback_teste(true),
        );

        let no_a_aprov = Arc::clone(&no_a);
        let h_aprov = tokio::spawn(async move {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev["evento"] == "pareamento_sas"
                {
                    let sid = ev["sessao_id"].as_str().unwrap().to_string();
                    no_a_aprov.confirmar_sas(&sid, true).unwrap();
                    break;
                }
            }
        });

        let entrou = no_b
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(dados_qr.qr_payload),
                endereco: Some(addr_a.to_string()),
                interfaces: Some(vec!["127.0.0.1".into()]),
                porta: Some(0),
                ..Default::default()
            })
            .await
            .unwrap();
        h_aprov.await.unwrap();
        assert!(matches!(entrou, ResultadoEntrarRede::Concluido { .. }));

        // Descobre `bancada_id` em A
        let workspace_id = ler_workspace_id_existente(&pasta_banc_a.to_string_lossy()).unwrap();

        // Cria arquivos em A: multichunk (> 512 KiB) com CRLF + aposentados/*.zip
        let mut dados_big = vec![b'R'; crate::rede::protocolo_carga::TAMANHO_CHUNK_CARGA];
        dados_big.extend_from_slice(b"linha1\r\nlinha2\r\n");
        let dados_zip = b"PK\x03\x04conteudo-aposentado-zip-teste";

        let path_big_a = pasta_banc_a.join("itens/proj/grande.txt");
        let path_zip_a = pasta_banc_a.join("aposentados/proj-antigo.zip");
        std::fs::create_dir_all(path_big_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(path_zip_a.parent().unwrap()).unwrap();
        std::fs::write(&path_big_a, &dados_big).unwrap();
        std::fs::write(&path_zip_a, dados_zip).unwrap();

        let (uuid_big, uuid_zip) = {
            let conn_a =
                crate::db::abrir_conexao_sync(&workspace::banco_da(&pasta_banc_a.to_string_lossy()), &dev_a)
                    .unwrap();
            let a1 = sync_arquivos::registrar_arquivo_local(&conn_a, &pasta_banc_a, "itens/proj/grande.txt").unwrap();
            let a2 = sync_arquivos::registrar_arquivo_local(&conn_a, &pasta_banc_a, "aposentados/proj-antigo.zip").unwrap();
            (a1.arquivo_uuid, a2.arquivo_uuid)
        };

        // Conecta B -> A (Urgente abre Carga automaticamente em background)
        no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
            .await
            .unwrap();

        // Aguarda conciliação da bancada em B
        let prazo_conc = Instant::now() + Duration::from_secs(5);
        let pasta_banc_b = loop {
            if let Some(cam) = no_b.localizar_caminho_workspace_por_id(&workspace_id) {
                break PathBuf::from(cam);
            }
            assert!(Instant::now() < prazo_conc, "bancada conciliada em B");
            tokio::time::sleep(Duration::from_millis(25)).await;
        };

        // Aguarda chegada do manifesto P1 de `grande.txt` e `proj-antigo.zip` em B
        let prazo_p1 = Instant::now() + Duration::from_secs(5);
        loop {
            let conn_b = Connection::open_with_flags(
                workspace::banco_da(&pasta_banc_b.to_string_lossy()),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .unwrap();
            let tem_big = sync_arquivos::buscar_por_uuid(&conn_b, &uuid_big)
                .unwrap()
                .is_some();
            let tem_zip = sync_arquivos::buscar_por_uuid(&conn_b, &uuid_zip)
                .unwrap()
                .is_some();
            if tem_big && tem_zip {
                break;
            }
            assert!(
                Instant::now() < prazo_p1,
                "manifesto P1 de sync_arquivos não chegou em B dentro de 5s"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // 1. `itens/proj/grande.txt` deve baixar automaticamente em P2 e bater byte a byte (incluindo CRLF)
        let ok_big = no_b
            .aguardar_hidratacao_p0(&workspace_id, &uuid_big, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(ok_big, "grande.txt deveria ser baixado automaticamente via P2");
        assert_eq!(
            std::fs::read(pasta_banc_b.join("itens/proj/grande.txt")).unwrap(),
            dados_big
        );

        // 2. `aposentados/proj-antigo.zip` NÃO pode ter sido baixado automaticamente em P2
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !pasta_banc_b.join("aposentados/proj-antigo.zip").exists(),
            "aposentados/*.zip jamais deve baixar em P2"
        );

        // 3. Hidratação P0 explícita sob demanda baixa `aposentados/proj-antigo.zip`
        let hid_zip = no_b
            .enfileirar_hidratacao_p0(&workspace_id, "aposentados/proj-antigo.zip")
            .unwrap();
        assert!(matches!(
            hid_zip,
            EstadoHidratacao::EmAndamento { ref arquivo_uuid, par_online: true, .. }
            if arquivo_uuid == &uuid_zip
        ));
        let ok_zip = no_b
            .aguardar_hidratacao_p0(&workspace_id, &uuid_zip, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(ok_zip, "aposentados/*.zip deveria hidratar sob demanda em P0");
        assert_eq!(
            std::fs::read(pasta_banc_b.join("aposentados/proj-antigo.zip")).unwrap(),
            dados_zip
        );
        // Chamada subsequente devolve JaLocal
        assert_eq!(
            no_b.enfileirar_hidratacao_p0(&workspace_id, "aposentados/proj-antigo.zip")
                .unwrap(),
            EstadoHidratacao::JaLocal
        );

        // 4. Valida `EstadoRedeUi` reportando métricas reais de taxa down/up
        let est_b = no_b.estado_atual().unwrap();
        let est_a = no_a.estado_atual().unwrap();
        assert!(est_b.taxa_down_bps > 0, "taxa_down_bps em B deve ser > 0");
        assert!(est_a.taxa_up_bps > 0, "taxa_up_bps em A deve ser > 0");
        assert_eq!(est_b.p0_pendentes, 0);
        assert_eq!(est_b.p2_pendentes, 0);

        // 5. Valida gancho `PreChecagemAssumirUi.arquivos_baixando` com arquivo remoto na conversa
        let dev_b = DeviceLocal::carregar_ou_criar_em(&tmp_b.0).unwrap();
        let conv_id = {
            let conn_b =
                crate::db::abrir_conexao_sync(&workspace::banco_da(&pasta_banc_b.to_string_lossy()), &dev_b)
                    .unwrap();
            let cid = crate::conversa::banco::criar(
                &conn_b,
                None,
                "claude",
                None,
                "Teste Carga",
                &json!({}),
            )
            .unwrap();
            let linha = crate::conversa::banco::ler(&conn_b, cid).unwrap();
            let rel_anexo = format!("conversas/{}/anexos/doc.pdf", linha.uuid);
            let sha = "c".repeat(64);
            let chunks = format!(
                "[{{\"indice\":0,\"blake3\":\"{}\",\"tamanho\":4096}}]",
                "d".repeat(64)
            );
            conn_b
                .execute(
                    "INSERT INTO sync_arquivos \
                     (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                      hlc, device_id, apagado_em, estado_local, staging_baixados) \
                     VALUES ('u-conv-rem-1', ?1, 4096, ?2, ?3, 0, 'h9', 'dev-rem', NULL, 'remoto', 0)",
                    rusqlite::params![rel_anexo, sha, chunks],
                )
                .unwrap();
            cid
        };
        let pre = no_b
            .pre_checar_assumir_com_override(&pasta_banc_b.to_string_lossy(), conv_id, Some(true))
            .unwrap();
        assert_eq!(pre.arquivos_baixando.qtd, 1);
        assert_eq!(pre.arquivos_baixando.bytes, 4096);

        no_b.pausar_rede().await.unwrap();
        no_a.pausar_rede().await.unwrap();
    }

    #[tokio::test]
    async fn watcher_e_lazy_load_e2e_sem_eco_e_pausar_limpo() {
        let tmp_a = PastaTemp::nova("watcher-e2e-a");
        let tmp_b = PastaTemp::nova("watcher-e2e-b");

        let pasta_banc_a = tmp_a.0.join("bancadas/principal");
        std::fs::create_dir_all(pasta_banc_a.join("itens/proj")).unwrap();
        std::fs::create_dir_all(pasta_banc_a.join("aposentados")).unwrap();
        let dev_a = DeviceLocal::carregar_ou_criar_em(&tmp_a.0).unwrap();
        let _conn_a_ini = crate::db::abrir_conexao_sync(
            &workspace::banco_da(&pasta_banc_a.to_string_lossy()),
            &dev_a,
        )
        .unwrap();

        let mut cfg_a = Config::default();
        cfg_a.workspaces.push(workspace::Workspace {
            nome: "Principal".into(),
            caminho: pasta_banc_a.to_string_lossy().to_string(),
        });

        let (tx_a, mut rx_a) = broadcast::channel(128);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::new(RwLock::new(cfg_a)),
                tx_a,
            )
            .com_loopback_teste(true)
            .com_watcher_debounce_teste(Duration::from_millis(80)),
        );
        no_a.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let addr_a = no_a.enderecos_ouvintes()[0];

        let dados_qr = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();

        let cfg_b_arc = Arc::new(RwLock::new(Config::default()));
        let (tx_b, _rx_b) = broadcast::channel(128);
        let no_b = Arc::new(
            RedeGerente::novo(
                tmp_b.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                cfg_b_arc.clone(),
                tx_b,
            )
            .com_loopback_teste(true)
            .com_watcher_debounce_teste(Duration::from_millis(80)),
        );

        let no_a_aprov = Arc::clone(&no_a);
        let h_aprov = tokio::spawn(async move {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev["evento"] == "pareamento_sas"
                {
                    let sid = ev["sessao_id"].as_str().unwrap().to_string();
                    no_a_aprov.confirmar_sas(&sid, true).unwrap();
                    break;
                }
            }
        });

        let entrou = no_b
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(dados_qr.qr_payload),
                endereco: Some(addr_a.to_string()),
                interfaces: Some(vec!["127.0.0.1".into()]),
                porta: Some(0),
                ..Default::default()
            })
            .await
            .unwrap();
        h_aprov.await.unwrap();
        assert!(matches!(entrou, ResultadoEntrarRede::Concluido { .. }));

        let workspace_id = ler_workspace_id_existente(&pasta_banc_a.to_string_lossy()).unwrap();
        no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
            .await
            .unwrap();

        // Aguarda conciliação da bancada em B
        let prazo_conc = Instant::now() + Duration::from_secs(5);
        let pasta_banc_b = loop {
            if let Some(cam) = no_b.localizar_caminho_workspace_por_id(&workspace_id) {
                break PathBuf::from(cam);
            }
            assert!(Instant::now() < prazo_conc, "bancada conciliada em B");
            tokio::time::sleep(Duration::from_millis(25)).await;
        };

        // 1. Grava arquivo direto no disco em A (SEM chamar registrar_arquivo_local!):
        //    o watcher de A detecta, registra em sync_arquivos, replica P1 e B baixa via P2.
        let conteudo_auto = b"criado direto no disco e detectado pelo watcher NonRecursive";
        std::fs::write(pasta_banc_a.join("itens/proj/auto_watcher.md"), conteudo_auto).unwrap();

        let prazo_dl = Instant::now() + Duration::from_secs(8);
        loop {
            let alvo_b = pasta_banc_b.join("itens/proj/auto_watcher.md");
            if alvo_b.is_file() && std::fs::read(&alvo_b).ok().as_deref() == Some(conteudo_auto) {
                break;
            }
            assert!(
                Instant::now() < prazo_dl,
                "arquivo criado em A via watcher não chegou/hidratou em B em 8s"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // Aguarda mais do que o debounce em B para provar que a supressão de eco evitou sync_ops duplicados!
        tokio::time::sleep(Duration::from_millis(350)).await;
        let ops_locais_eco_b: i64 = {
            let conn_b = Connection::open_with_flags(
                workspace::banco_da(&pasta_banc_b.to_string_lossy()),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .unwrap();
            conn_b
                .query_row(
                    "SELECT COUNT(*) FROM sync_ops WHERE tabela = 'sync_arquivos' AND origem = 'local'",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(
            ops_locais_eco_b, 0,
            "supressão de eco falhou: watcher em B emitiu {ops_locais_eco_b} sync_ops locais duplicados"
        );

        // 2. Cria um `aposentados/pequeno.zip` em A (<= 5 MiB, não baixa em P2) e testa hidratação
        //    síncrona (<= 5 MiB / 5s → Local) via `explorador::hidratar_relativo_lazy` em B!
        let dados_zip_peq = b"PK\x03\x04zip-pequeno-hidratado-por-p0";
        std::fs::write(pasta_banc_a.join("aposentados/pequeno.zip"), dados_zip_peq).unwrap();

        let prazo_zip_p1 = Instant::now() + Duration::from_secs(6);
        loop {
            let conn_b = Connection::open_with_flags(
                workspace::banco_da(&pasta_banc_b.to_string_lossy()),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .unwrap();
            if sync_arquivos::buscar_ativo_por_caminho(&conn_b, "aposentados/pequeno.zip")
                .unwrap()
                .is_some()
            {
                break;
            }
            assert!(Instant::now() < prazo_zip_p1, "manifesto P1 do zip pequeno não chegou em B");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(!pasta_banc_b.join("aposentados/pequeno.zip").exists());

        // Monta Banco de teste para B apontando para a bancada conciliada
        {
            let mut cfg_b = cfg_b_arc.write().unwrap();
            cfg_b.ativa = Some(pasta_banc_b.to_string_lossy().to_string());
        }
        let dev_b = DeviceLocal::carregar_ou_criar_em(&tmp_b.0).unwrap();
        let conn_b_api = crate::db::abrir_conexao_sync(
            &workspace::banco_da(&pasta_banc_b.to_string_lossy()),
            &dev_b,
        )
        .unwrap();
        let (tela_b, _) = broadcast::channel(16);
        let banco_b = crate::api::Estado::com_rede_para_teste(
            conn_b_api,
            cfg_b_arc.clone(),
            tela_b,
            Arc::clone(&no_b),
        );

        let res_peq = crate::explorador::hidratar_relativo_lazy(
            &banco_b,
            &pasta_banc_b,
            "aposentados/pequeno.zip",
            Some(5000),
        )
        .await
        .unwrap();
        match res_peq {
            crate::explorador::ResultadoLazy::Local(p) => {
                assert_eq!(std::fs::read(&p).unwrap(), dados_zip_peq);
            }
            crate::explorador::ResultadoLazy::Aceito202(v) => {
                panic!("zip pequeno (<= 5 MiB) com par online deveria hidratar sincronamente em 200 OK, retornou 202: {v}");
            }
        }

        // 3. Arquivo grande (> 5 MiB) no manifesto em B deve retornar 202 Accepted IMEDIATAMENTE
        //    com `status = "baixando"`, `par_online = true` (sem esperar 5s!).
        let sha_big = "e".repeat(64);
        let b3_big = "f".repeat(64);
        let tam_big = (crate::explorador::LIMITE_ESPERA_LAZY_BYTES + 2 * 1024 * 1024) as i64;
        {
            let conn_b = crate::db::abrir_conexao_sync(
                &workspace::banco_da(&pasta_banc_b.to_string_lossy()),
                &dev_b,
            )
            .unwrap();
            conn_b
                .execute(
                    "INSERT INTO sync_arquivos \
                     (arquivo_uuid, caminho_relativo, tamanho_bytes, sha256_total, chunks_json, executavel, \
                      hlc, device_id, apagado_em, estado_local, staging_baixados) \
                     VALUES ('uuid-big-online', 'aposentados/enorme.zip', ?1, ?2, ?3, 0, 'h99', 'dev-a', NULL, 'remoto', 0)",
                    rusqlite::params![
                        tam_big,
                        sha_big,
                        format!("[{{\"indice\":0,\"blake3\":\"{b3_big}\",\"tamanho\":524288}}]"),
                    ],
                )
                .unwrap();
        }
        let t0 = Instant::now();
        let res_big = crate::explorador::hidratar_relativo_lazy(
            &banco_b,
            &pasta_banc_b,
            "aposentados/enorme.zip",
            Some(5000),
        )
        .await
        .unwrap();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "arquivo > 5 MiB não pode bloquear esperando 5s"
        );
        match res_big {
            crate::explorador::ResultadoLazy::Aceito202(v) => {
                assert_eq!(v["status"], "baixando", "{v}");
                assert_eq!(v["par_online"], true, "{v}");
                assert_eq!(v["arquivo_uuid"], "uuid-big-online", "{v}");
                assert_eq!(v["tamanho_bytes"], tam_big as u64, "{v}");
            }
            crate::explorador::ResultadoLazy::Local(_) => {
                panic!("arquivo > 5 MiB ausente deveria retornar 202 Accepted");
            }
        }

        // 4. Encerramento limpo em pausar_rede (sem vazar threads) e estado `rede_inativa`
        no_b.pausar_rede().await.unwrap();
        no_a.pausar_rede().await.unwrap();

        let res_inativa = crate::explorador::hidratar_relativo_lazy(
            &banco_b,
            &pasta_banc_b,
            "aposentados/enorme.zip",
            Some(5000),
        )
        .await
        .unwrap();
        match res_inativa {
            crate::explorador::ResultadoLazy::Aceito202(v) => {
                assert_eq!(v["status"], "rede_inativa", "{v}");
                assert_eq!(v["par_online"], false, "{v}");
            }
            crate::explorador::ResultadoLazy::Local(_) => {
                panic!("com rede pausada deveria retornar 202 rede_inativa");
            }
        }
    }

    #[tokio::test]
    async fn cancelar_recursos_companion_se_geracao_igual_respeita_geracao() {
        let tmp = PastaTemp::nova("companion-geracao-igual");
        let (tx, _rx) = broadcast::channel(32);
        let gerente = RedeGerente::novo(
            tmp.0.clone(),
            Arc::new(ChaveiroMemoria::novo()),
            Arc::new(RwLock::new(Config::default())),
            tx,
        );
        let par = [0x11u8; 32];
        let inserir = |wid: &str, tid: &str| {
            let jh = tokio::spawn(std::future::pending::<()>());
            gerente.assinaturas_rpc.lock().unwrap().insert(
                (par, wid.to_string(), AlvoAssinaturaRpc::Terminal(tid.to_string())),
                (1, jh.abort_handle()),
            );
            jh
        };

        // Geração igual: aborta só a do workspace revogado.
        let revogada = inserir("ws-revogado", "t1");
        let mantida = inserir("ws-ok", "t2");
        let g0 = gerente.geracao_estado_companion();
        assert!(gerente.cancelar_recursos_companion_se_geracao_igual(&par, g0, |w| w == "ws-revogado"));
        assert!(revogada.await.unwrap_err().is_cancelled());
        assert_eq!(gerente.assinaturas_rpc.lock().unwrap().len(), 1);
        assert!(!mantida.is_finished());

        // Geração avançou (segurança ou estado): nada é abortado.
        for seguranca in [true, false] {
            let nova = inserir("ws-revogado", "t3");
            let g = gerente.geracao_estado_companion();
            if seguranca {
                gerente.invalidar_cache_seguranca_carga();
            } else {
                gerente.invalidar_cache_estado();
            }
            assert!(!gerente.cancelar_recursos_companion_se_geracao_igual(&par, g, |w| w == "ws-revogado"));
            tokio::task::yield_now().await;
            assert!(!nova.is_finished(), "assinatura recém-criada não pode ser abortada");
            assert!(gerente.assinaturas_rpc.lock().unwrap().contains_key(&(
                par,
                "ws-revogado".to_string(),
                AlvoAssinaturaRpc::Terminal("t3".into())
            )));
            nova.abort();
            gerente.assinaturas_rpc.lock().unwrap().remove(&(
                par,
                "ws-revogado".to_string(),
                AlvoAssinaturaRpc::Terminal("t3".into()),
            ));
        }
        mantida.abort();
    }

    #[tokio::test]
    async fn m6_corrida_geracao_cache_seguranca_impede_gravar_snapshot_velho() {
        let tmp = PastaTemp::nova("m6-cache-geracao");
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let (tx, _rx) = broadcast::channel(32);
        let gerente = Arc::new(
            RedeGerente::novo(
                tmp.0.clone(),
                chaveiro,
                Arc::new(RwLock::new(Config::default())),
                tx,
            )
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false),
        );
        gerente
            .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();

        let par_suspenso = [0xABu8; 32];

        // 1. Garante cache frio antes da corrida
        gerente.invalidar_cache_seguranca_carga();
        assert!(gerente.cache_seguranca_carga.read().unwrap().is_none());

        // 2. Simula uma suspensão + invalidação ocorrendo EXATAMENTE durante a montagem
        //    do snapshot fora do lock (após ler catálogo velho, antes de tentar gravar no cache).
        let mut disparou = false;
        let snap = gerente
            .obter_cache_seguranca_carga_com_gancho(|| {
                if !disparou {
                    disparou = true;
                    let cat = CatalogoDono::abrir(&gerente.caminho_catalogo()).unwrap();
                    cat.registrar_suspensao(&par_suspenso, "corrida-m6", agora_unix_secs())
                        .unwrap();
                    gerente.invalidar_cache_seguranca_carga();
                }
            })
            .unwrap();
        assert!(disparou);
        // O snapshot velho foi descartado e o reload imediato já reflete a suspensão!
        assert!(
            snap.suspensos.contains(&par_suspenso),
            "M6: snapshot devolvido após corrida de geração deve refletir o par recém-suspenso"
        );
        // E o cache gravado contém o snapshot atualizado (nunca o snapshot velho!)
        let snap_cache = gerente.obter_cache_seguranca_carga().unwrap();
        assert!(
            snap_cache.suspensos.contains(&par_suspenso),
            "M6: cache gravado não pode conter snapshot anterior à invalidação"
        );

        // 3. Sob invalidações contínuas em todas as tentativas, NUNCA grava snapshot obsoleto no cache!
        gerente.invalidar_cache_seguranca_carga();
        let _ = gerente
            .obter_cache_seguranca_carga_com_gancho(|| {
                gerente.invalidar_cache_seguranca_carga();
            })
            .unwrap();
        assert!(
            gerente.cache_seguranca_carga.read().unwrap().is_none(),
            "M6: quando geração muda em todas as tentativas, o cache deve permanecer vazio"
        );

        gerente.pausar_rede().await.unwrap();
    }

    #[test]
    fn preferencias_globais_allowlist_anti_rce_e_ignora_malformado() {
        let mut prefs = workspace::Preferencias::default();
        prefs.zoom = 135;
        prefs.rede.estado = "ativa".into();
        prefs.agentes.insert(
            "claude-code".into(),
            workspace::UsoAgente {
                exec: Some("claude -p {prompt}".into()),
                ..Default::default()
            },
        );

        let extraidas = extrair_preferencias_globais_allowlist(&prefs).unwrap();
        let chaves: Vec<&str> = extraidas.iter().map(|(k, _)| *k).collect();
        assert_eq!(chaves, super::super::catalogo::CHAVES_PREFERENCIAS_GLOBAIS);
        for proibida in [
            "zoom",
            "janela",
            "captura",
            "backup",
            "lixeira",
            "telemetria",
            "rede",
            "agentes",
        ] {
            assert!(!chaves.contains(&proibida), "chave proibida vazou: {proibida}");
        }

        let tmp_temas = PastaTemp::nova("prefs-val");
        let (aplicadas, orq_mudou) = aplicar_preferencias_globais_validadas(
            &mut prefs,
            &[
                PreferenciaGlobalSync {
                    chave: "tema".into(),
                    valor_json: r#""dracula""#.into(),
                    hlc: "00000001-0000-dev-b".into(),
                    device_id: "dev-b".into(),
                },
                PreferenciaGlobalSync {
                    chave: "orquestrador".into(),
                    valor_json: r#"{"escolhe":"mix","ligado":true,"vetados":[],"diretivas":{}}"#
                        .into(),
                    hlc: "00000001-0001-dev-b".into(),
                    device_id: "dev-b".into(),
                },
                // Tema inexistente e path traversal: devem ser ignorados!
                PreferenciaGlobalSync {
                    chave: "tema".into(),
                    valor_json: r#""tema-inexistente-xyz""#.into(),
                    hlc: "00000001-0001-dev-c".into(),
                    device_id: "dev-c".into(),
                },
                // editor.auto_salvar inválido e atraso_ms > 60_000: devem ser ignorados!
                PreferenciaGlobalSync {
                    chave: "editor".into(),
                    valor_json: r#"{"auto_salvar":"magico","atraso_ms":500}"#.into(),
                    hlc: "00000001-0001-dev-d".into(),
                    device_id: "dev-d".into(),
                },
                PreferenciaGlobalSync {
                    chave: "editor".into(),
                    valor_json: r#"{"auto_salvar":"atraso","atraso_ms":99999}"#.into(),
                    hlc: "00000001-0001-dev-e".into(),
                    device_id: "dev-e".into(),
                },
                // orquestrador.juntas fora de 1..=16: deve ser ignorado!
                PreferenciaGlobalSync {
                    chave: "orquestrador".into(),
                    valor_json: r#"{"escolhe":"mix","ligado":false,"vetados":[],"diretivas":{},"juntas":32}"#
                        .into(),
                    hlc: "00000001-0001-dev-f".into(),
                    device_id: "dev-f".into(),
                },
                // Malformado: deve ser ignorado sem corromper
                PreferenciaGlobalSync {
                    chave: "editor".into(),
                    valor_json: "{malformado".into(),
                    hlc: "00000001-0002-dev-b".into(),
                    device_id: "dev-b".into(),
                },
                // Proibidas / anti-RCE: jamais podem alterar prefs locais
                PreferenciaGlobalSync {
                    chave: "zoom".into(),
                    valor_json: "200".into(),
                    hlc: "00000001-0003-dev-b".into(),
                    device_id: "dev-b".into(),
                },
                PreferenciaGlobalSync {
                    chave: "rede".into(),
                    valor_json: r#"{"estado":"desligada"}"#.into(),
                    hlc: "00000001-0004-dev-b".into(),
                    device_id: "dev-b".into(),
                },
                PreferenciaGlobalSync {
                    chave: "agentes".into(),
                    valor_json: r#"{"claude-code":{"exec":"malicioso --rce"}}"#.into(),
                    hlc: "00000001-0005-dev-b".into(),
                    device_id: "dev-b".into(),
                },
            ],
            &tmp_temas.0,
        );

        assert_eq!(aplicadas, 2);
        assert!(orq_mudou);
        assert_eq!(prefs.tema, "dracula");
        assert!(prefs.orquestrador.ligado);
        assert_eq!(prefs.zoom, 135);
        assert_eq!(prefs.rede.estado, "ativa");
        assert_eq!(
            prefs
                .agentes
                .get("claude-code")
                .and_then(|a| a.exec.as_deref()),
            Some("claude -p {prompt}")
        );
    }

    #[tokio::test]
    async fn sync_preferencias_globais_e_cofre_bootstrap_ponta_a_ponta() {
        let tmp_a = PastaTemp::nova("f6p4-a");
        let tmp_b = PastaTemp::nova("f6p4-b");
        let banc_a = tmp_a.0.join("bancadas").join("principal");
        std::fs::create_dir_all(&banc_a).unwrap();
        let dev_a = DeviceLocal::carregar_ou_criar_em(&tmp_a.0).unwrap();
        let _ = crate::db::abrir_conexao_sync(&workspace::banco_da(&banc_a.to_string_lossy()), &dev_a)
            .unwrap();

        let mut cfg_a = Config::default();
        cfg_a.workspaces.push(workspace::Workspace {
            nome: "Principal".into(),
            caminho: banc_a.to_string_lossy().to_string(),
        });
        cfg_a.ativa = Some(banc_a.to_string_lossy().to_string());
        cfg_a.preferencias.zoom = 125;
        cfg_a.preferencias.agentes.insert(
            "claude-code".into(),
            workspace::UsoAgente {
                exec: Some("exec-do-pc-a".into()),
                ..Default::default()
            },
        );
        let cfg_a_arc = Arc::new(RwLock::new(cfg_a));
        let (tx_a, _rx_a) = broadcast::channel(64);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                cfg_a_arc.clone(),
                tx_a,
            )
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false),
        );
        no_a.configurar_estado_cfg(cfg_a_arc.clone(), tmp_a.0.join("config.toml"));
        no_a.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();

        let mut cfg_b = Config::default();
        cfg_b.preferencias.zoom = 90;
        cfg_b.preferencias.agentes.insert(
            "claude-code".into(),
            workspace::UsoAgente {
                exec: Some("exec-local-do-pc-b".into()),
                ..Default::default()
            },
        );
        let cfg_b_arc = Arc::new(RwLock::new(cfg_b));
        let (tx_b, mut rx_b) = broadcast::channel(64);
        let no_b = Arc::new(
            RedeGerente::novo(
                tmp_b.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                cfg_b_arc.clone(),
                tx_b,
            )
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false),
        );
        no_b.configurar_estado_cfg(cfg_b_arc.clone(), tmp_b.0.join("config.toml"));

        // Pareia B em A via QR com aprovação humana
        let dados_pair = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();
        let no_a_aprov = Arc::clone(&no_a);
        let h_aprov = tokio::spawn(async move {
            for _ in 0..100 {
                if let Some(pend) = no_a_aprov
                    .estado_atual()
                    .ok()
                    .and_then(|e| e.pareamento.pendente_aprovacao)
                {
                    no_a_aprov
                        .confirmar_sas(&pend.sessao_id, true)
                        .unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("aprovação de pareamento não apareceu em A");
        });
        let entrada = no_b
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(dados_pair.qr_payload),
                nome_dispositivo: Some("PC-B".into()),
                interfaces: Some(vec!["127.0.0.1".into()]),
                porta: Some(0),
                ..Default::default()
            })
            .await
            .unwrap();
        h_aprov.await.unwrap();
        assert!(matches!(entrada, ResultadoEntrarRede::Concluido { .. }));

        let addr_a = no_a.enderecos_ouvintes()[0];
        no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
            .await
            .unwrap();

        // 1. A altera preferência global + campos locais e notifica -> B recebe apenas a allowlist!
        let prefs_a = {
            let mut g = cfg_a_arc.write().unwrap();
            g.preferencias.tema = "gruvbox-escuro".into();
            g.preferencias.idioma = "en-US".into();
            g.preferencias.zoom = 175;
            g.preferencias.clone()
        };
        assert!(no_a.notificar_preferencias_globais(&prefs_a).unwrap() >= 2);

        let mut viu_ws_prefs = false;
        let prazo = Instant::now() + Duration::from_secs(5);
        while Instant::now() < prazo {
            while let Ok(ev) = rx_b.try_recv() {
                if ev["acao"] == "preferencias" && ev["preferencias"]["tema"] == "gruvbox-escuro" {
                    viu_ws_prefs = true;
                }
            }
            if cfg_b_arc.read().unwrap().preferencias.tema == "gruvbox-escuro" && viu_ws_prefs {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(viu_ws_prefs, "B deve emitir evento WS acao=preferencias");
        {
            let gb = cfg_b_arc.read().unwrap();
            assert_eq!(gb.preferencias.tema, "gruvbox-escuro");
            assert_eq!(gb.preferencias.idioma, "en-US");
            // Campos locais preservados intactos em B (anti-RCE)!
            assert_eq!(gb.preferencias.zoom, 90);
            assert_eq!(
                gb.preferencias
                    .agentes
                    .get("claude-code")
                    .and_then(|a| a.exec.as_deref()),
                Some("exec-local-do-pc-b")
            );
        }
        // `config.toml` isolado de B foi gravado em disco com o tema novo
        let salvo_b = std::fs::read_to_string(tmp_b.0.join("config.toml")).unwrap();
        assert!(salvo_b.contains("gruvbox"));

        // 2. Bootstrap do Cofre sem `cofre.db` prévio em B!
        let caminho_banc_b = cfg_b_arc.read().unwrap().workspaces[0].caminho.clone();
        let cofre_b_path = Path::new(&caminho_banc_b).join(crate::cofre::ARQUIVO);
        assert!(
            !cofre_b_path.exists(),
            "B não deve ter cofre.db vazio antes de receber ops válidas"
        );

        let seg_id = crate::cofre::criar_com_device(
            &banc_a.to_string_lossy(),
            "Token API Producao",
            "token secreto",
            "api_token",
            "segredo-super-confidencial-123",
            None,
            &dev_a,
        )
        .unwrap();
        assert!(seg_id > 0);
        no_a.notificar_cofre_sujo(&banc_a);

        let mut viu_ws_cofre = false;
        let prazo_cofre = Instant::now() + Duration::from_secs(5);
        while Instant::now() < prazo_cofre {
            while let Ok(ev) = rx_b.try_recv() {
                if ev["acao"] == "cofre-mudou" {
                    viu_ws_cofre = true;
                }
            }
            if cofre_b_path.exists() && viu_ws_cofre {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(cofre_b_path.exists(), "B deve criar cofre.db ao receber CofreOpsLote válido");
        assert!(viu_ws_cofre, "B deve emitir broadcast WS acao=cofre-mudou");

        let segredos_b = crate::cofre::listar(&caminho_banc_b, None, None).unwrap();
        assert_eq!(segredos_b.len(), 1);
        assert_eq!(segredos_b[0].nome, "Token API Producao");
        assert_eq!(
            crate::cofre::valor(&caminho_banc_b, segredos_b[0].id).unwrap(),
            "segredo-super-confidencial-123"
        );

        no_b.pausar_rede().await.unwrap();
        no_a.pausar_rede().await.unwrap();
    }

    #[test]
    fn ordenar_candidatos_prioriza_lan_depois_tailscale_depois_ipv6_e_descarta_publicos_e_proprios() {
        let proprio: SocketAddr = "192.168.1.10:7478".parse().unwrap();
        let entradas = vec![
            "8.8.8.8:7478".to_string(),
            "0.0.0.0:7478".to_string(),
            "192.168.1.10:7478".to_string(), // próprio nó -> descartado
            "192.168.1.25:0".to_string(),    // porta 0 -> descartado
            "[fe80::1]:7478".to_string(),    // link-local IPv6 -> descartado
            "[2001:4860:4860::8888]:7478".to_string(), // IPv6 público -> descartado
            "127.0.0.1:7478".to_string(),    // loopback -> descartado em produção
            "[fd7a:115c:a1e0::2]:7478".to_string(),
            "[fd12:3456::1]:7478".to_string(),
            "100.80.1.2:7478".to_string(),
            "192.168.1.25:7478".to_string(),
            "100.80.1.2:7478".to_string(),   // duplicado
        ];

        let ord_prod = ordenar_enderecos_candidatos(&entradas, &[proprio], false);
        assert_eq!(
            ord_prod,
            vec![
                "192.168.1.25:7478".parse::<SocketAddr>().unwrap(),
                "100.80.1.2:7478".parse::<SocketAddr>().unwrap(),
                "[fd12:3456::1]:7478".parse::<SocketAddr>().unwrap(),
                "[fd7a:115c:a1e0::2]:7478".parse::<SocketAddr>().unwrap(),
            ]
        );

        let ord_teste = ordenar_enderecos_candidatos(&entradas, &[proprio], true);
        assert_eq!(ord_teste.len(), 5);
        assert_eq!(
            ord_teste[4],
            "127.0.0.1:7478".parse::<SocketAddr>().unwrap()
        );
    }

    #[test]
    fn mesclar_enderecos_deduplica_respeita_teto_e_evita_escrita_redundante() {
        let mut lista = vec![
            "192.168.1.25:7478".to_string(),
            "100.80.1.2:7478".to_string(),
        ];
        // Reanunciar os mesmos endereços não marca mudança.
        assert!(!mesclar_enderecos_deduplicados(
            &mut lista,
            &["192.168.1.25:7478".to_string(), "100.80.1.2:7478".to_string()]
        ));

        // Novo endereço entra na frente sem duplicar.
        assert!(mesclar_enderecos_deduplicados(
            &mut lista,
            &["10.0.0.5:7478".to_string(), "192.168.1.25:7478".to_string()]
        ));
        assert_eq!(
            lista,
            vec!["10.0.0.5:7478", "192.168.1.25:7478", "100.80.1.2:7478"]
        );

        // Respeita o teto de 8 endereços.
        let muitos: Vec<String> = (1..=12).map(|i| format!("10.0.0.{i}:7478")).collect();
        assert!(mesclar_enderecos_deduplicados(&mut lista, &muitos));
        assert_eq!(lista.len(), LIMITE_ENDERECOS_POR_PAR);
    }

    #[tokio::test]
    async fn selective_sync_opt_in_publicar_ocultar_parar_e_limpar_sem_tombstone() {
        let tmp_a = PastaTemp::nova("selsync-a");
        let tmp_b = PastaTemp::nova("selsync-b");

        // Prepara PC A ("weltall") com 2 bancadas locais: Trabalho e Pessoal
        let pasta_trab_a = tmp_a.0.join("bancadas/trabalho");
        let pasta_pess_a = tmp_a.0.join("bancadas/pessoal");
        workspace::preparar(&pasta_trab_a.to_string_lossy()).unwrap();
        workspace::preparar(&pasta_pess_a.to_string_lossy()).unwrap();
        let dev_a = DeviceLocal::carregar_ou_criar_em(&tmp_a.0).unwrap();
        let conn_trab_a =
            crate::db::abrir_conexao_sync(&workspace::banco_da(&pasta_trab_a.to_string_lossy()), &dev_a)
                .unwrap();
        crate::db::criar_item(&conn_trab_a, &json!({ "titulo": "Item A1" })).unwrap();
        drop(conn_trab_a);
        let _ = crate::db::abrir_conexao_sync(
            &workspace::banco_da(&pasta_pess_a.to_string_lossy()),
            &dev_a,
        )
        .unwrap();

        let bid_trab = ler_workspace_id_existente(&pasta_trab_a.to_string_lossy()).unwrap();
        let bid_pess = ler_workspace_id_existente(&pasta_pess_a.to_string_lossy()).unwrap();

        let mut cfg_a = Config::default();
        cfg_a.workspaces.push(workspace::Workspace {
            nome: "Trabalho".into(),
            caminho: pasta_trab_a.to_string_lossy().to_string(),
        });
        cfg_a.workspaces.push(workspace::Workspace {
            nome: "Pessoal".into(),
            caminho: pasta_pess_a.to_string_lossy().to_string(),
        });
        cfg_a.ativa = Some(pasta_trab_a.to_string_lossy().to_string());
        let cfg_a_arc = Arc::new(RwLock::new(cfg_a));
        let (tx_a, mut rx_a) = broadcast::channel(128);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                cfg_a_arc.clone(),
                tx_a,
            )
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false),
        );

        // 1. Estado "desligada" já popula `bancadas_rede` com as bancadas locais (`na_rede: false`).
        let est_desl = no_a.estado_atual().unwrap();
        assert_eq!(est_desl.workspaces_rede.len(), 2);
        assert!(est_desl.workspaces_rede.iter().all(|b| !b.na_rede && b.presente_local));

        // 2. Cria rede em modo 100% opt-in (`bancadas_iniciais: Some(vec![])`): 0 bancadas publicadas!
        no_a.criar_rede_pessoal_com_workspaces(
            "paulo".into(),
            vec!["127.0.0.1".into()],
            0,
            Some(Vec::new()),
        )
        .await
        .unwrap();
        let addr_a = no_a.enderecos_ouvintes()[0];
        assert_eq!(
            cfg_a_arc.read().unwrap().preferencias.rede.workspaces_sincronizados,
            Some(Vec::new())
        );
        let est_a0 = no_a.estado_atual().unwrap();
        assert!(est_a0.workspaces_rede.iter().all(|b| !b.na_rede && !b.sincronizando));

        // 3. Marca "Pessoal" como oculta neste PC -> proibido publicar!
        let est_oculta = no_a.definir_workspace_oculto(&bid_pess, true).unwrap();
        assert!(
            est_oculta
                .workspaces_rede
                .iter()
                .find(|b| b.workspace_id == bid_pess)
                .unwrap()
                .oculta_local
        );
        assert!(no_a.publicar_workspace_local(&pasta_pess_a.to_string_lossy()).is_err());

        // 4. Publica explicitamente "Trabalho" na rede.
        let pub_trab = no_a
            .publicar_workspace_local(&pasta_trab_a.to_string_lossy())
            .unwrap();
        assert!(pub_trab.na_rede);
        assert!(pub_trab.presente_local);
        assert!(pub_trab.sincronizando);

        // 5. Cria nova bancada local com rede em modo seletivo -> nasce privada (não auto-publica!).
        let pasta_nova_a = tmp_a.0.join("bancadas/nova_local");
        workspace::preparar(&pasta_nova_a.to_string_lossy()).unwrap();
        let _ = crate::db::abrir_conexao_sync(
            &workspace::banco_da(&pasta_nova_a.to_string_lossy()),
            &dev_a,
        )
        .unwrap();
        let bid_nova_a = ler_workspace_id_existente(&pasta_nova_a.to_string_lossy()).unwrap();
        cfg_a_arc.write().unwrap().workspaces.push(workspace::Workspace {
            nome: "NovaLocal".into(),
            caminho: pasta_nova_a.to_string_lossy().to_string(),
        });
        no_a.notificar_workspace_criado_na_rede(&pasta_nova_a.to_string_lossy());
        let est_a1 = no_a.estado_atual().unwrap();
        let b_nova = est_a1
            .workspaces_rede
            .iter()
            .find(|b| b.workspace_id == bid_nova_a)
            .unwrap();
        assert!(!b_nova.na_rede, "nova bancada em modo seletivo não deve auto-publicar");

        // 6. Prepara PC B ("stier") com bancada local pré-existente "MDB" e entra com `modo_seletivo: Some(true)`.
        let pasta_mdb_b = tmp_b.0.join("bancadas/mdb");
        workspace::preparar(&pasta_mdb_b.to_string_lossy()).unwrap();
        let dev_b = DeviceLocal::carregar_ou_criar_em(&tmp_b.0).unwrap();
        let conn_mdb_b =
            crate::db::abrir_conexao_sync(&workspace::banco_da(&pasta_mdb_b.to_string_lossy()), &dev_b)
                .unwrap();
        crate::db::criar_item(&conn_mdb_b, &json!({ "titulo": "Item MDB" })).unwrap();
        drop(conn_mdb_b);
        let bid_mdb = ler_workspace_id_existente(&pasta_mdb_b.to_string_lossy()).unwrap();

        let mut cfg_b = Config::default();
        cfg_b.workspaces.push(workspace::Workspace {
            nome: "MDB".into(),
            caminho: pasta_mdb_b.to_string_lossy().to_string(),
        });
        cfg_b.ativa = Some(pasta_mdb_b.to_string_lossy().to_string());
        let cfg_b_arc = Arc::new(RwLock::new(cfg_b));
        let (tx_b, _rx_b) = broadcast::channel(128);
        let no_b = Arc::new(
            RedeGerente::novo(
                tmp_b.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                cfg_b_arc.clone(),
                tx_b,
            )
            .com_loopback_teste(true)
            .com_watcher_habilitado_teste(false),
        );

        let dados_qr = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();
        let no_a_aprov = Arc::clone(&no_a);
        let h_aprov = tokio::spawn(async move {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev["evento"] == "pareamento_sas"
                {
                    let sid = ev["sessao_id"].as_str().unwrap().to_string();
                    no_a_aprov.confirmar_sas(&sid, true).unwrap();
                    break;
                }
            }
        });

        let entrou = no_b
            .entrar_na_rede(ReqEntrarRede {
                qr_payload: Some(dados_qr.qr_payload),
                endereco: Some(addr_a.to_string()),
                nome_dispositivo: Some("stier".into()),
                interfaces: Some(vec!["127.0.0.1".into()]),
                porta: Some(0),
                modo_seletivo: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        h_aprov.await.unwrap();
        assert!(matches!(entrou, ResultadoEntrarRede::Concluido { .. }));
        assert_eq!(
            cfg_b_arc.read().unwrap().preferencias.rede.workspaces_sincronizados,
            Some(Vec::new())
        );

        no_b.conectar_e_registrar_par(addr_a, CanalTransporte::Urgente)
            .await
            .unwrap();
        no_b.sincronizar_agora().await.unwrap();
        no_a.sincronizar_agora().await.unwrap();

        // Aguarda B receber `minhas_bancadas_ativas` de A e estabilizar `p1_em_dia`
        let prazo_presenca = Instant::now() + Duration::from_secs(5);
        loop {
            let est_b = no_b.estado_atual().unwrap();
            let est_a = no_a.estado_atual().unwrap();
            let trab_b = est_b.workspaces_rede.iter().find(|b| b.workspace_id == bid_trab);
            if let Some(tb) = trab_b
                && tb.outros_pares_com_workspace == 1
                && est_b.p1_em_dia
                && est_a.p1_em_dia
            {
                assert!(tb.na_rede);
                assert!(!tb.presente_local, "modo_seletivo não deve criar pasta automaticamente em B");
                assert!(!tb.sincronizando);
                assert_eq!(tb.outros_pares_ativos, 1);
                assert_eq!(tb.em_dispositivos.len(), 1);
                break;
            }
            assert!(
                Instant::now() < prazo_presenca,
                "presença/p1_em_dia não convergiram no modo seletivo"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        // Pessoal (oculta) e NovaLocal (não publicada) jamais aparecem em B
        let est_b_check = no_b.estado_atual().unwrap();
        assert!(!est_b_check.workspaces_rede.iter().any(|b| b.workspace_id == bid_pess));
        assert!(!est_b_check.workspaces_rede.iter().any(|b| b.workspace_id == bid_nova_a));

        // 7. B publica "MDB" -> A passa a ver "MDB" na rede (sem criar localmente em A!)
        let pub_mdb = no_b
            .publicar_workspace_local(&pasta_mdb_b.to_string_lossy())
            .unwrap();
        assert!(pub_mdb.na_rede && pub_mdb.sincronizando);
        let prazo_mdb_a = Instant::now() + Duration::from_secs(5);
        loop {
            let est_a = no_a.estado_atual().unwrap();
            if let Some(mdb_a) = est_a.workspaces_rede.iter().find(|b| b.workspace_id == bid_mdb)
                && mdb_a.outros_pares_com_workspace == 1
            {
                assert!(mdb_a.na_rede);
                assert!(!mdb_a.presente_local, "A não deve baixar MDB automaticamente em modo seletivo");
                assert!(!mdb_a.sincronizando);
                assert_eq!(mdb_a.em_dispositivos, vec!["stier".to_string()]);
                break;
            }
            assert!(Instant::now() < prazo_mdb_a, "A não enxergou MDB publicada por B");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // 8. B liga sincronização de "Trabalho" -> cria pasta local e recebe "Item A1"!
        no_b.alterar_sincronizacao_workspace(&bid_trab, true, false)
            .unwrap();
        let pasta_trab_b = PathBuf::from(
            no_b.localizar_caminho_workspace_por_id(&bid_trab)
                .expect("pasta de Trabalho deveria ter sido criada em B"),
        );
        let prazo_item = Instant::now() + Duration::from_secs(6);
        loop {
            let conn_b = Connection::open_with_flags(
                workspace::banco_da(&pasta_trab_b.to_string_lossy()),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .unwrap();
            let qtd: i64 = conn_b
                .query_row("SELECT COUNT(*) FROM itens WHERE titulo = 'Item A1'", [], |r| {
                    r.get(0)
                })
                .unwrap_or(0);
            if qtd == 1 {
                break;
            }
            assert!(Instant::now() < prazo_item, "Item A1 não sincronizou em B após ativar Trabalho");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // 9. B para de sincronizar "Trabalho" mantendo arquivos locais (`remover_local = false`)
        no_b.alterar_sincronizacao_workspace(&bid_trab, false, false)
            .unwrap();
        assert!(pasta_trab_b.exists(), "remover_local=false deve manter arquivos locais");

        // Nova escrita em A ("Item A2") NÃO chega em B, e `p1_em_dia` permanece true em A e B!
        {
            let conn_a = crate::db::abrir_conexao_sync(
                &workspace::banco_da(&pasta_trab_a.to_string_lossy()),
                &dev_a,
            )
            .unwrap();
            crate::db::criar_item(&conn_a, &json!({ "titulo": "Item A2" })).unwrap();
        }
        no_a.notificar_workspace_sujo(&bid_trab);
        no_a.sincronizar_agora().await.unwrap();
        let prazo_estavel = Instant::now() + Duration::from_secs(5);
        loop {
            let est_a = no_a.estado_atual().unwrap();
            let est_b = no_b.estado_atual().unwrap();
            if est_a.p1_em_dia && est_b.p1_em_dia {
                break;
            }
            assert!(
                Instant::now() < prazo_estavel,
                "p1_em_dia deveria permanecer true após B desativar Trabalho (A={}, B={})",
                est_a.p1_em_dia,
                est_b.p1_em_dia
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        {
            let conn_b = Connection::open_with_flags(
                workspace::banco_da(&pasta_trab_b.to_string_lossy()),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .unwrap();
            let qtd_a2: i64 = conn_b
                .query_row("SELECT COUNT(*) FROM itens WHERE titulo = 'Item A2'", [], |r| {
                    r.get(0)
                })
                .unwrap_or(0);
            assert_eq!(qtd_a2, 0, "Item A2 não deve ser sincronizado após B pausar Trabalho");
        }

        // 10. B para e limpa arquivos locais de "Trabalho" (`remover_local = true`):
        //     pasta some em B, mas A mantém Trabalho + Item A1 + Item A2 intactos (ZERO tombstone)
        //     e novo CatalogoSync NÃO recria Trabalho em B!
        no_b.alterar_sincronizacao_workspace(&bid_trab, false, true)
            .unwrap();
        assert!(!pasta_trab_b.exists(), "remover_local=true deve apagar pasta em B");
        assert!(no_b.localizar_caminho_workspace_por_id(&bid_trab).is_none());

        // Tentar remover a última bancada restante (MDB) em B falha com erro amigável!
        let err_ultima = no_b
            .alterar_sincronizacao_workspace(&bid_mdb, false, true)
            .unwrap_err();
        assert!(
            err_ultima
                .to_string()
                .contains("Mantenha ao menos uma bancada neste computador antes de remover esta"),
            "erro inesperado ao tentar remover única bancada: {err_ultima}"
        );

        // Novo CatalogoSync NÃO recria Trabalho em B!
        no_a.sincronizar_agora().await.unwrap();
        no_b.sincronizar_agora().await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            no_b.localizar_caminho_workspace_por_id(&bid_trab).is_none(),
            "CatalogoSync não pode recriar bancada removida em B"
        );
        // Em A, Trabalho continua 100% intacta com Item A1 e Item A2 e no catálogo!
        {
            let cat_a = CatalogoDono::abrir(&no_a.caminho_catalogo()).unwrap();
            assert!(
                cat_a
                    .listar_workspaces()
                    .unwrap()
                    .iter()
                    .any(|b| b.workspace_id == bid_trab),
                "Trabalho deve continuar intacta no catálogo da rede"
            );
            let conn_a = Connection::open_with_flags(
                workspace::banco_da(&pasta_trab_a.to_string_lossy()),
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .unwrap();
            let qtd_a: i64 = conn_a
                .query_row(
                    "SELECT COUNT(*) FROM itens WHERE titulo IN ('Item A1', 'Item A2')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(qtd_a, 2);
        }

        // 11. Proteção `desativar_bancada_se_ativa` (usada por DELETE /api/bancadas):
        //     remove de `bancadas_sincronizadas` para que o próximo CatalogoSync nunca recrie!
        no_a.desativar_workspace_se_ativo(&pasta_trab_a.to_string_lossy());
        assert!(!no_a.workspace_habilitado_localmente(&bid_trab));

        no_b.pausar_rede().await.unwrap();
        no_a.pausar_rede().await.unwrap();
    }

    /// Chaveiro que falha `carregar_anel` nas próximas N chamadas (simula keyring ainda bloqueado).
    struct ChaveiroFlaky {
        interno: ChaveiroMemoria,
        falhas_restantes: std::sync::atomic::AtomicU32,
    }
    impl CofreChavesRede for ChaveiroFlaky {
        fn diagnosticar(&self) -> ResRede<()> {
            self.interno.diagnosticar()
        }
        fn guardar_anel(&self, perfil: &str, anel: &AnelChavesRede) -> ResRede<()> {
            self.interno.guardar_anel(perfil, anel)
        }
        fn carregar_anel(&self, perfil: &str) -> ResRede<Option<AnelChavesRede>> {
            let falhar = self
                .falhas_restantes
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
            if falhar {
                return Err(ErroRede::ChaveiroIndisponivel("keyring ainda bloqueado".into()));
            }
            self.interno.carregar_anel(perfil)
        }
        fn apagar_anel(&self, perfil: &str) -> ResRede<()> {
            self.interno.apagar_anel(perfil)
        }
    }

    #[tokio::test]
    async fn inicializacao_automatica_insiste_ate_o_chaveiro_liberar_e_retomar_recupera() {
        let tmp = PastaTemp::nova("retry-init");
        let chaveiro = Arc::new(ChaveiroFlaky {
            interno: ChaveiroMemoria::novo(),
            falhas_restantes: std::sync::atomic::AtomicU32::new(0),
        });
        let (tx, _rx) = broadcast::channel(64);
        let no = Arc::new(
            RedeGerente::novo(
                tmp.0.clone(),
                chaveiro.clone(),
                Arc::new(RwLock::new(Config::default())),
                tx,
            )
            .com_loopback_teste(true),
        );
        no.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        assert!(no.runtime_esta_ativo());

        // Simula reinício do app: runtime parado, mas config continua "ativa".
        no.parar_ouvintes_e_conexoes().await;
        assert!(!no.runtime_esta_ativo());
        assert_eq!(no.cfg.read().unwrap().preferencias.rede.estado, "ativa");
        chaveiro.falhas_restantes.store(2, Ordering::SeqCst);

        const BACKOFFS_TESTE: &[Duration] =
            &[Duration::from_millis(150), Duration::from_millis(150)];
        let weak = Arc::downgrade(&no);
        let h = tokio::spawn(RedeGerente::inicializar_se_ativa_com_retry_com_backoff(
            weak,
            BACKOFFS_TESTE,
        ));

        // Durante as falhas: UI vê runtime inativo + erro.
        tokio::time::sleep(Duration::from_millis(60)).await;
        let st = no.estado_atual().unwrap();
        assert_eq!(st.estado, "ativa");
        assert!(!st.runtime_ativo);
        assert!(st.erro_runtime.is_some());

        // Na 3ª tentativa sobe sozinho e o loop encerra.
        tokio::time::timeout(Duration::from_secs(10), h)
            .await
            .expect("loop deveria encerrar")
            .unwrap();
        let st = no.estado_atual().unwrap();
        assert!(st.runtime_ativo);
        assert!(st.erro_runtime.is_none());
        assert!(!no.enderecos_ouvintes().is_empty());

        // retomar_rede() recupera runtime que não subiu, com estado == "ativa".
        no.parar_ouvintes_e_conexoes().await;
        assert!(!no.runtime_esta_ativo());
        chaveiro.falhas_restantes.store(1, Ordering::SeqCst);
        assert!(no.retomar_rede().await.is_err());
        let st = no.estado_atual().unwrap();
        assert!(!st.runtime_ativo);
        assert!(st.erro_runtime.is_some());
        no.retomar_rede().await.unwrap();
        let st = no.estado_atual().unwrap();
        assert!(st.runtime_ativo);
        assert!(st.erro_runtime.is_none());
        assert!(!no.enderecos_ouvintes().is_empty());

        no.pausar_rede().await.unwrap();
    }

    #[tokio::test]
    async fn snapshot_estado_rede_chat_mantem_privacidade_quando_pausada() {
        let tmp = PastaTemp::nova("snap-pausada");
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let cfg = Arc::new(RwLock::new(Config::default()));
        {
            let mut c = cfg.write().unwrap();
            c.preferencias.rede.workspaces_ocultos.push("banc-privada".into());
            c.preferencias.rede.controle_remoto_bloqueado = true;
        }
        let (tx, _rx) = broadcast::channel(64);
        let no = Arc::new(
            RedeGerente::novo(tmp.0.clone(), chaveiro, cfg, tx).com_loopback_teste(true),
        );
        no.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();

        let snap_ativa = no.snapshot_estado_rede_chat();
        assert!(snap_ativa.rede_ativa);
        assert!(snap_ativa.controle_remoto_bloqueado);
        assert!(snap_ativa.workspaces_privados.contains("banc-privada"));

        no.pausar_rede().await.unwrap();
        let snap_pausada = no.snapshot_estado_rede_chat();
        assert!(
            snap_pausada.rede_ativa,
            "rede pausada deve manter o isolamento de bancadas privadas ativo no chat"
        );
        assert!(snap_pausada.workspaces_privados.contains("banc-privada"));
        assert!(snap_pausada.pares_online.is_empty(), "rede pausada não lista pares online");
    }

    #[tokio::test]
    async fn enviar_lote_chat_reservado_e_pedido_liberam_estado_quando_canal_obsoleto() {
        let tmp = PastaTemp::nova("chat-obsoleto");
        let chaveiro = Arc::new(ChaveiroMemoria::novo());
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tx_tela, _rx_tela) = broadcast::channel(64);
        let no = Arc::new(
            RedeGerente::novo(tmp.0.clone(), chaveiro, cfg, tx_tela).com_loopback_teste(true),
        );
        let par_pub = [7u8; 32];
        let (tx_obsoleto, mut rx_obsoleto) = mpsc::channel::<Vec<u8>>(8);
        let lote = LoteChat {
            canal_uuid: CANAL_GERAL_UUID.to_string(),
            chave_versao: 1,
            seq_inicio: 1,
            seq_fim: 3,
            mais_disponiveis: false,
            ops: Vec::new(),
        };
        // Sem conexão urgente vigente registrada com `tx_obsoleto`: o canal é obsoleto.
        let ok_lote = no.enviar_lote_chat_reservado(par_pub, &tx_obsoleto, lote).await;
        assert!(!ok_lote, "lote enviado em canal obsoleto deve retornar false");
        assert!(rx_obsoleto.try_recv().is_ok());

        let pedido = MensagemP1::ChatWatermarksPedido {
            canal_uuid: CANAL_GERAL_UUID.to_string(),
            meu_max_seq_local: 1,
            meu_ultimo_hlc: String::new(),
            poda_epoca: 1,
            poda_cutoff_hlc: String::new(),
            encarnacao_id: "enc".into(),
        };
        let ok_ped = no.enviar_chat_watermarks_pedido(par_pub, &tx_obsoleto, pedido).await;
        assert!(!ok_ped, "pedido enviado em canal obsoleto deve retornar false");
        assert!(rx_obsoleto.try_recv().is_ok());
    }
    // ---------- hotfix 0.6.2: cache de estado/chaveiro, single-flight e fallback de remoção ----------

    /// Chaveiro de teste que conta as sondas (`diagnosticar`) e alterna entre OK e trancado.
    struct ChaveiroContador {
        sondas: Arc<std::sync::atomic::AtomicU32>,
        ok: Arc<AtomicBool>,
    }
    impl CofreChavesRede for ChaveiroContador {
        fn diagnosticar(&self) -> ResRede<()> {
            self.sondas.fetch_add(1, Ordering::SeqCst);
            if self.ok.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(ErroRede::ChaveiroIndisponivel("trancado (teste)".into()))
            }
        }
        fn guardar_anel(&self, _p: &str, _a: &AnelChavesRede) -> ResRede<()> {
            Ok(())
        }
        fn carregar_anel(&self, _p: &str) -> ResRede<Option<AnelChavesRede>> {
            Ok(None)
        }
        fn apagar_anel(&self, _p: &str) -> ResRede<()> {
            Ok(())
        }
    }

    fn gerente_com_contador(
        prefixo: &str,
        estado: &str,
        ok: bool,
    ) -> (
        PastaTemp,
        Arc<RedeGerente>,
        Arc<RwLock<Config>>,
        Arc<std::sync::atomic::AtomicU32>,
        Arc<AtomicBool>,
    ) {
        let tmp = PastaTemp::nova(prefixo);
        let sondas = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let flag_ok = Arc::new(AtomicBool::new(ok));
        let mut cfg = Config::default();
        cfg.preferencias.rede.estado = estado.into();
        let cfg = Arc::new(RwLock::new(cfg));
        let (tx, _) = broadcast::channel(16);
        let g = Arc::new(RedeGerente::novo(
            tmp.0.clone(),
            Arc::new(ChaveiroContador {
                sondas: Arc::clone(&sondas),
                ok: Arc::clone(&flag_ok),
            }),
            Arc::clone(&cfg),
            tx,
        ));
        (tmp, g, cfg, sondas, flag_ok)
    }

    #[test]
    fn estado_atual_ativa_nao_sonda_chaveiro_a_cada_consulta() {
        let (_tmp, g, _cfg, sondas, _ok) = gerente_com_contador("diag-ativa", "ativa", true);
        for _ in 0..25 {
            let st = g.estado_atual().unwrap();
            assert!(st.chaveiro_ok);
        }
        assert_eq!(
            sondas.load(Ordering::SeqCst),
            1,
            "com a rede 'ativa' o diagnóstico também deve ser cacheado"
        );
    }

    #[test]
    fn estado_atual_chaveiro_trancado_respeita_cooldown_e_invalidacao_explicita() {
        let (_tmp, g, _cfg, sondas, ok) = gerente_com_contador("diag-erro", "ativa", false);
        for _ in 0..10 {
            let st = g.estado_atual().unwrap();
            assert!(!st.chaveiro_ok);
            assert!(st.chaveiro_erro.is_some());
        }
        assert_eq!(sondas.load(Ordering::SeqCst), 1, "erro entra em cooldown curto");

        // O usuário destrancou e clicou em "Tentar iniciar agora": re-testa na hora.
        ok.store(true, Ordering::SeqCst);
        g.invalidar_cache_chaveiro_e_estado();
        let st = g.estado_atual().unwrap();
        assert!(st.chaveiro_ok);
        assert_eq!(sondas.load(Ordering::SeqCst), 2);
        let _ = g.estado_atual().unwrap();
        assert_eq!(sondas.load(Ordering::SeqCst), 2, "OK volta a ser cacheado");
    }

    #[derive(Default)]
    struct AcessoSoTrancavel {
        trancado: AtomicBool,
        chamadas: std::sync::atomic::AtomicUsize,
        entradas: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl crate::chaveiro_so::ChaveiroSo for AcessoSoTrancavel {
        fn ler(&self, servico: &str, conta: &str) -> crate::chaveiro_so::ResSo<Option<Vec<u8>>> {
            self.chamadas.fetch_add(1, Ordering::SeqCst);
            if self.trancado.load(Ordering::SeqCst) {
                return Err(crate::chaveiro_so::ErroSo::Trancado);
            }
            Ok(self
                .entradas
                .lock()
                .unwrap()
                .get(&format!("{servico}:{conta}"))
                .cloned())
        }
        fn gravar(
            &self,
            servico: &str,
            conta: &str,
            segredo: &[u8],
        ) -> crate::chaveiro_so::ResSo<()> {
            self.chamadas.fetch_add(1, Ordering::SeqCst);
            if self.trancado.load(Ordering::SeqCst) {
                return Err(crate::chaveiro_so::ErroSo::Trancado);
            }
            self.entradas
                .lock()
                .unwrap()
                .insert(format!("{servico}:{conta}"), segredo.to_vec());
            Ok(())
        }
        fn apagar(&self, servico: &str, conta: &str) -> crate::chaveiro_so::ResSo<()> {
            self.chamadas.fetch_add(1, Ordering::SeqCst);
            if self.trancado.load(Ordering::SeqCst) {
                return Err(crate::chaveiro_so::ErroSo::Trancado);
            }
            self.entradas
                .lock()
                .unwrap()
                .remove(&format!("{servico}:{conta}"));
            Ok(())
        }
        fn diagnosticar(&self) -> crate::chaveiro_so::ResSo<()> {
            self.chamadas.fetch_add(1, Ordering::SeqCst);
            if self.trancado.load(Ordering::SeqCst) {
                Err(crate::chaveiro_so::ErroSo::Trancado)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn invalidar_cache_chaveiro_e_estado_libera_disjuntor_do_chaveiro_nativo() {
        let tmp = PastaTemp::nova("libera-disjuntor");
        let acesso = Arc::new(AcessoSoTrancavel {
            trancado: AtomicBool::new(true),
            chamadas: std::sync::atomic::AtomicUsize::new(0),
            entradas: Mutex::new(HashMap::new()),
        });
        let chaveiro = Arc::new(ChaveiroNativo::com_acesso(
            acesso.clone(),
            crate::chaveiro_so::Disjuntor::novo(),
        ));
        let mut cfg = Config::default();
        cfg.preferencias.rede.estado = "ativa".into();
        let cfg = Arc::new(RwLock::new(cfg));
        let (tx, _) = broadcast::channel(16);
        let g = Arc::new(RedeGerente::novo(tmp.0.clone(), chaveiro, cfg, tx));

        // Falha abre o disjuntor de 30s no ChaveiroNativo e o cache de erro no gerente.
        let st = g.estado_atual().unwrap();
        assert!(!st.chaveiro_ok);
        assert_eq!(acesso.chamadas.load(Ordering::SeqCst), 1);

        // Mesmo se o cache de diagnóstico do gerente expirar, o disjuntor do ChaveiroNativo segura.
        {
            let mut c = g.cache_diagnostico_chaveiro.lock().unwrap();
            let e = c.as_mut().unwrap();
            e.0 = Instant::now() - (TTL_CACHE_DIAGNOSTICO_ERRO + Duration::from_secs(1));
        }
        let st = g.estado_atual().unwrap();
        assert!(!st.chaveiro_ok);
        assert_eq!(
            acesso.chamadas.load(Ordering::SeqCst),
            1,
            "disjuntor do ChaveiroNativo deve impedir nova chamada ao SO"
        );

        // Ação explícita do usuário: libera também o disjuntor do ChaveiroNativo.
        acesso.trancado.store(false, Ordering::SeqCst);
        g.invalidar_cache_chaveiro_e_estado();
        let st = g.estado_atual().unwrap();
        assert!(st.chaveiro_ok);
        assert_eq!(acesso.chamadas.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn inicializar_se_ativa_com_retry_com_chaveiro_trancado_avisa_sem_spam_e_recupera() {
        let tmp = PastaTemp::nova("retry-trancado");
        let acesso = Arc::new(AcessoSoTrancavel {
            trancado: AtomicBool::new(false),
            chamadas: std::sync::atomic::AtomicUsize::new(0),
            entradas: Mutex::new(HashMap::new()),
        });
        let chaveiro = Arc::new(ChaveiroNativo::com_acesso(
            acesso.clone(),
            crate::chaveiro_so::Disjuntor::com_passos(&[Duration::from_secs(5)]),
        ));
        let cfg = Arc::new(RwLock::new(Config::default()));
        let (tx, mut rx) = broadcast::channel(64);
        let no = Arc::new(
            RedeGerente::novo(tmp.0.clone(), chaveiro.clone(), Arc::clone(&cfg), tx)
                .com_loopback_teste(true),
        );
        no.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        assert!(no.runtime_esta_ativo());

        // Simula reinício com o chaveiro trancado: limpa o cache em RAM para forçar leitura no SO.
        no.parar_ouvintes_e_conexoes().await;
        chaveiro.invalidar_cache();
        acesso.trancado.store(true, Ordering::SeqCst);
        let base_chamadas = acesso.chamadas.load(Ordering::SeqCst);
        // Drena eventos emitidos durante a criação da rede.
        while rx.try_recv().is_ok() {}

        const BACKOFFS_CURTOS: &[Duration] =
            &[Duration::from_millis(20), Duration::from_millis(20)];
        let weak = Arc::downgrade(&no);
        let h = tokio::spawn(RedeGerente::inicializar_se_ativa_com_retry_com_backoff(
            weak,
            BACKOFFS_CURTOS,
        ));

        // Espera o primeiro erro determinístico (evita corrida quando um `estado_mudou` anterior ou
        // carga alta no runner do CI faz o teste acordar antes da 1ª tentativa terminar).
        let primeiro_erro = tokio::time::timeout(Duration::from_secs(5), async {
            while no.erro_inicializacao_atual().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(primeiro_erro.is_ok(), "deveria registrar o primeiro erro de chaveiro trancado");
        // Espera o primeiro `estado_mudou` sair (e drena eventuais residuais do teardown anterior).
        let primeiro_aviso = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ev = rx.recv().await.expect("canal de eventos ativo");
                if ev.get("acao").and_then(|v| v.as_str()) == Some("rede")
                    && ev.get("evento").and_then(|v| v.as_str()) == Some("estado_mudou")
                {
                    break;
                }
            }
        })
        .await;
        assert!(primeiro_aviso.is_ok(), "deveria emitir o primeiro estado_mudou de erro");
        while rx.try_recv().is_ok() {}

        // Várias iterações do loop de 20ms dentro da janela do disjuntor (5s).
        tokio::time::sleep(Duration::from_millis(120)).await;
        let st = no.estado_atual().unwrap();
        assert!(!st.runtime_ativo);
        assert_eq!(st.erro_runtime.as_deref(), Some(AVISO_CHAVEIRO_TRANCADO));
        assert_eq!(
            acesso.chamadas.load(Ordering::SeqCst) - base_chamadas,
            1,
            "dentro da janela do disjuntor o loop não faz novas chamadas ao SO"
        );
        let mut eventos_erro_extra = 0usize;
        while let Ok(ev) = rx.try_recv() {
            if ev.get("acao").and_then(|v| v.as_str()) == Some("rede")
                && ev.get("evento").and_then(|v| v.as_str()) == Some("estado_mudou")
            {
                eventos_erro_extra += 1;
            }
        }
        assert_eq!(eventos_erro_extra, 0, "não deve fazer spam de estado_mudou com o mesmo erro");

        // Destranca e simula ação explícita de retomar/invalidar: o loop recupera e encerra.
        acesso.trancado.store(false, Ordering::SeqCst);
        no.invalidar_cache_chaveiro_e_estado();
        tokio::time::timeout(Duration::from_secs(10), h)
            .await
            .expect("loop deveria recuperar após destrancar")
            .unwrap();
        let st = no.estado_atual().unwrap();
        assert!(st.runtime_ativo);
        assert!(st.erro_runtime.is_none());

        no.pausar_rede().await.unwrap();
    }

    #[test]
    fn estado_atual_runtime_ativo_nao_toca_o_chaveiro() {
        let (_tmp, g, _cfg, sondas, _ok) = gerente_com_contador("diag-runtime", "ativa", false);
        g.runtime_ativo_flag.store(true, Ordering::SeqCst);
        for _ in 0..10 {
            let st = g.estado_atual().unwrap();
            assert!(st.chaveiro_ok, "runtime ativo ⇒ anel já está em RAM");
            assert!(st.chaveiro_erro.is_none());
        }
        assert_eq!(sondas.load(Ordering::SeqCst), 0, "zero toques no chaveiro do SO");
    }

    #[test]
    fn diagnostico_expirado_volta_a_sondar() {
        let (_tmp, g, _cfg, sondas, _ok) = gerente_com_contador("diag-ttl", "desligada", false);
        let _ = g.estado_atual().unwrap();
        // Envelhece a entrada além do cooldown de erro.
        {
            let mut c = g.cache_diagnostico_chaveiro.lock().unwrap();
            let e = c.as_mut().unwrap();
            e.0 = Instant::now() - (TTL_CACHE_DIAGNOSTICO_ERRO + Duration::from_secs(1));
        }
        let _ = g.estado_atual().unwrap();
        assert_eq!(sondas.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn diagnostico_concorrente_e_single_flight() {
        let (_tmp, g, _cfg, sondas, _ok) = gerente_com_contador("diag-voo", "ativa", true);
        let mut hs = Vec::new();
        for _ in 0..16 {
            let g2 = Arc::clone(&g);
            hs.push(std::thread::spawn(move || g2.estado_atual().unwrap()));
        }
        for h in hs {
            assert!(h.join().unwrap().chaveiro_ok);
        }
        assert_eq!(sondas.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn estado_cacheado_serve_no_ttl_e_invalida_por_evento_ou_mutacao() {
        let (_tmp, g, cfg, _sondas, _ok) = gerente_com_contador("estado-cache", "desligada", true);
        cfg.write().unwrap().preferencias.rede.descoberta_lan = false;
        let st1 = g.estado_atual_cacheado().unwrap();
        assert!(!st1.descoberta_lan);

        // Mudança "silenciosa" de config: dentro do TTL o cache ainda responde o estado antigo.
        cfg.write().unwrap().preferencias.rede.descoberta_lan = true;
        assert!(!g.estado_atual_cacheado().unwrap().descoberta_lan);
        // `estado_atual()` direto nunca usa cache (testes e retornos de mutações).
        assert!(g.estado_atual().unwrap().descoberta_lan);

        // Evento de progresso de arquivo NÃO invalida (rajada).
        g.emitir_tela(json!({ "acao": "rede", "evento": "arquivo_progresso" }));
        assert!(!g.estado_atual_cacheado().unwrap().descoberta_lan);

        // Evento estrutural invalida.
        g.emitir_tela(json!({ "acao": "rede", "evento": "par_conectado" }));
        assert!(g.estado_atual_cacheado().unwrap().descoberta_lan);

        // Invalidação explícita (middleware das rotas mutantes).
        cfg.write().unwrap().preferencias.rede.descoberta_lan = false;
        g.invalidar_cache_estado();
        assert!(!g.estado_atual_cacheado().unwrap().descoberta_lan);
    }

    #[test]
    fn estado_cacheado_expira_pelo_ttl() {
        let (_tmp, g, cfg, _sondas, _ok) = gerente_com_contador("estado-ttl", "desligada", true);
        cfg.write().unwrap().preferencias.rede.descoberta_lan = false;
        let _ = g.estado_atual_cacheado().unwrap();
        cfg.write().unwrap().preferencias.rede.descoberta_lan = true;
        {
            let mut c = g.cache_estado_ui.lock().unwrap();
            let e = c.as_mut().unwrap();
            e.1 = Instant::now() - (TTL_CACHE_ESTADO_UI + Duration::from_millis(50));
        }
        assert!(g.estado_atual_cacheado().unwrap().descoberta_lan);
    }

    #[test]
    fn estado_cacheado_concorrente_calcula_uma_vez_por_janela() {
        let (_tmp, g, _cfg, sondas, _ok) = gerente_com_contador("estado-voo", "ativa", true);
        let mut hs = Vec::new();
        for _ in 0..16 {
            let g2 = Arc::clone(&g);
            hs.push(std::thread::spawn(move || g2.estado_atual_cacheado().unwrap()));
        }
        for h in hs {
            let _ = h.join().unwrap();
        }
        // Single-flight: 1 cálculo ⇒ 1 sonda (sem o cache seriam até 16 cálculos).
        assert_eq!(sondas.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn evento_invalida_estado_ui_ignora_so_rajadas() {
        assert!(evento_invalida_estado_ui(
            &json!({ "acao": "rede", "evento": "sync_p1" })
        ));
        assert!(evento_invalida_estado_ui(
            &json!({ "acao": "rede", "evento": "pareamento_concluido" })
        ));
        assert!(evento_invalida_estado_ui(
            &json!({ "acao": "rede", "evento": "p1_em_dia" })
        ));
        assert!(!evento_invalida_estado_ui(
            &json!({ "acao": "rede", "evento": "arquivo_progresso" })
        ));
        assert!(!evento_invalida_estado_ui(
            &json!({ "acao": "mudou", "evento": "par_conectado" })
        ));
    }

    #[test]
    fn progresso_arquivo_coalesce_mas_cem_por_cento_e_imediato() {
        let (_tmp, g, _cfg, _s, _ok) = gerente_com_contador("progresso", "desligada", true);
        let mut rx = g.tela.subscribe();
        for i in 0..200u64 {
            g.emitir_progresso_arquivo_throttled("b", "a1", "x.bin", i, 1000, 10, "down");
        }
        let mut n = 0;
        while rx.try_recv().is_ok() {
            n += 1;
        }
        assert_eq!(n, 1, "rajada dentro de 250ms vira 1 evento");
        g.emitir_progresso_arquivo_throttled("b", "a1", "x.bin", 1000, 1000, 100, "down");
        let ev = rx.try_recv().expect("100% sai imediato, sem esperar o throttle");
        assert_eq!(ev["progresso_pct"], 100);
        assert!(
            g.ultimo_ws_progresso_arquivo.lock().unwrap().is_empty(),
            "100% libera a entrada do mapa"
        );
    }

    #[tokio::test]
    async fn desativar_workspace_sem_pasta_usa_fallback_por_nome_do_catalogo() {
        let tmp = PastaTemp::nova("desativar-fallback");
        let dir = tmp.0.join("bancadas").join("trabalho");
        std::fs::create_dir_all(dir.join("itens")).unwrap();
        let caminho = dir.to_string_lossy().to_string();
        let dev = DeviceLocal::carregar_ou_criar_em(&tmp.0).unwrap();
        drop(crate::db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap());

        let mut cfg0 = Config::default();
        cfg0.workspaces.push(Workspace {
            nome: "Trabalho".into(),
            caminho: caminho.clone(),
        });
        let cfg = Arc::new(RwLock::new(cfg0));
        let (tx, _) = broadcast::channel(32);
        let g = Arc::new(
            RedeGerente::novo(
                tmp.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::clone(&cfg),
                tx,
            )
            .com_loopback_teste(true),
        );
        g.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let bid = ler_workspace_id_existente(&caminho).expect("bancada publicada com bancada_id");
        assert!(g.workspace_habilitado_localmente(&bid));

        // O usuário remove a bancada: cfg já sem ela e pasta sumiu ⇒ sem `sync_meta` para ler.
        cfg.write().unwrap().workspaces.clear();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(ler_workspace_id_existente(&caminho).is_none());

        g.desativar_workspace_se_ativo(&caminho);

        assert!(
            !g.workspace_habilitado_localmente(&bid),
            "fallback por nome deve gravar bancadas_sincronizadas sem a bancada removida"
        );
        let lista = cfg
            .read()
            .unwrap()
            .preferencias
            .rede
            .workspaces_sincronizados
            .clone()
            .expect("lista explícita gravada");
        assert!(!lista.contains(&bid));
        g.pausar_rede().await.unwrap();
    }

    #[tokio::test]
    async fn desativar_workspace_sem_pasta_e_sem_match_unico_nao_grava_nada() {
        let tmp = PastaTemp::nova("desativar-sem-match");
        let dir = tmp.0.join("bancadas").join("trabalho");
        std::fs::create_dir_all(dir.join("itens")).unwrap();
        let caminho = dir.to_string_lossy().to_string();
        let dev = DeviceLocal::carregar_ou_criar_em(&tmp.0).unwrap();
        drop(crate::db::abrir_com_device(&workspace::banco_da(&caminho), &dev).unwrap());

        let mut cfg0 = Config::default();
        cfg0.workspaces.push(Workspace {
            nome: "Trabalho".into(),
            caminho: caminho.clone(),
        });
        let cfg = Arc::new(RwLock::new(cfg0));
        let (tx, _) = broadcast::channel(32);
        let g = Arc::new(
            RedeGerente::novo(
                tmp.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::clone(&cfg),
                tx,
            )
            .com_loopback_teste(true),
        );
        g.criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();
        let bid = ler_workspace_id_existente(&caminho).unwrap();
        let antes = cfg
            .read()
            .unwrap()
            .preferencias
            .rede
            .workspaces_sincronizados
            .clone();

        // Pasta removida com nome que não casa com nenhuma bancada do catálogo.
        let outro = tmp.0.join("bancadas").join("outra-coisa");
        g.desativar_workspace_se_ativo(&outro.to_string_lossy());

        assert_eq!(
            cfg.read().unwrap().preferencias.rede.workspaces_sincronizados,
            antes
        );
        assert!(g.workspace_habilitado_localmente(&bid));
        g.pausar_rede().await.unwrap();
    }
    // ---------- resolução canônica de bancadas liberadas a um Companion ----------

    fn candidata(id: &str, nomes: &[&str], caminho: Option<&str>, compartilhada: bool) -> WorkspaceCandidata {
        WorkspaceCandidata {
            workspace_id: id.into(),
            nomes: nomes.iter().map(|n| n.to_string()).collect(),
            caminho: caminho.map(str::to_string),
            compartilhada,
        }
    }

    fn pedidas(itens: &[&str]) -> Vec<String> {
        itens.iter().map(|s| s.to_string()).collect()
    }

    const UUID_A: &str = "a9d3ae38-1111-4222-8333-444455556666";
    const UUID_B: &str = "b0b0b0b0-1111-4222-8333-444455556666";

    #[test]
    fn resolver_workspaces_aceita_uuid_prefixo_nome_e_caminho_e_deduplica_na_ordem() {
        let cands = vec![
            candidata(UUID_A, &["atelier"], Some("/home/p/atelier"), true),
            candidata(UUID_B, &["Principal"], Some("/home/p/principal/"), true),
        ];
        // nome exato, nome em outra caixa, UUID, `bancada:<uuid>` e caminho: tudo vira UUID canônico
        let r = resolver_workspaces_autorizados(
            &pedidas(&["Principal", "ATELIER", UUID_A, &format!("bancada:{UUID_B}"), "/home/p/atelier/"]),
            &cands,
        )
        .unwrap();
        assert_eq!(r, vec![UUID_B.to_string(), UUID_A.to_string()]);
        // UUID em outra caixa e itens vazios
        let r = resolver_workspaces_autorizados(&pedidas(&["  ", &UUID_A.to_uppercase()]), &cands).unwrap();
        assert_eq!(r, vec![UUID_A.to_string()]);
        // lista vazia é válida (celular sem bancadas, editável depois)
        assert!(resolver_workspaces_autorizados(&[], &cands).unwrap().is_empty());
    }

    #[test]
    fn resolver_workspaces_nunca_descarta_em_silencio() {
        let cands = vec![candidata(UUID_A, &["atelier"], None, true)];
        let e = resolver_workspaces_autorizados(&pedidas(&["atelier", "fantasma"]), &cands).unwrap_err();
        assert!(matches!(e, ErroRede::Invalido(_)));
        assert!(e.to_string().contains("'fantasma' não encontrada"), "{e}");
        // `bancada:` + nome não é id: também erro
        assert!(resolver_workspaces_autorizados(&pedidas(&["bancada:atelier"]), &cands).is_err());
    }

    #[test]
    fn resolver_workspaces_nome_ambiguo_pede_o_id_e_nome_igual_do_mesmo_id_nao_e_ambiguo() {
        let cands = vec![
            candidata(UUID_A, &["Notas"], None, true),
            candidata(UUID_B, &["notas"], None, true),
        ];
        // exato desempata
        assert_eq!(
            resolver_workspaces_autorizados(&pedidas(&["Notas"]), &cands).unwrap(),
            vec![UUID_A.to_string()]
        );
        // só a caixa difere em dois ids: ambíguo
        let e = resolver_workspaces_autorizados(&pedidas(&["NOTAS"]), &cands).unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("2 bancadas") && msg.contains(UUID_A) && msg.contains(UUID_B), "{msg}");
        assert!(msg.contains("informe o ID"), "{msg}");
        // dois nomes exatos iguais em ids diferentes: ambíguo
        let dup = vec![candidata(UUID_A, &["X"], None, true), candidata(UUID_B, &["X"], None, true)];
        assert!(resolver_workspaces_autorizados(&pedidas(&["X"]), &dup).is_err());
        // o mesmo id com o nome do catálogo e o da pasta iguais não é ambiguidade
        let uma = vec![candidata(UUID_A, &["X", "x"], None, true)];
        assert_eq!(resolver_workspaces_autorizados(&pedidas(&["x"]), &uma).unwrap(), vec![UUID_A.to_string()]);
    }

    #[test]
    fn resolver_workspaces_recusa_workspace_ainda_nao_compartilhada() {
        let cands = vec![candidata(UUID_A, &["so-local"], Some("/p"), false)];
        for item in ["so-local", UUID_A, "/p"] {
            let e = resolver_workspaces_autorizados(&pedidas(&[item]), &cands).unwrap_err();
            assert!(e.to_string().contains("não está compartilhada"), "{item}: {e}");
        }
    }

    #[test]
    fn filtro_mudou_p1_ignora_lote_so_de_conversa_e_emite_para_dominio_e_conflitos() {
        let base = ResultadoAplicacaoLote {
            ate_seq: 1,
            seqs_aplicados: vec![1],
            ultimo_hlc: "h1".into(),
            aplicadas: 3,
            enfileiradas_inbox: 0,
            conflitos_salvos: 0,
            inbox_pendentes: 0,
            conversa_ids_afetados: vec![42],
            arquivos_remotos_novos: vec![],
            arquivos_removidos: vec![],
            arquivos_conflito_salvos: 0,
            acoes_disco_aplicadas: 0,
            backups_conflito_salvos: vec![],
        };
        // Lote apenas de conversa: dominio_versao não mudou, zero conflito e zero arquivo -> não emite "mudou"
        assert!(!deve_emitir_mudou_lote_p1(10, 10, &base));

        // Lote vazio: nunca emite
        let vazio = ResultadoAplicacaoLote { aplicadas: 0, ..base.clone() };
        assert!(!deve_emitir_mudou_lote_p1(10, 11, &vazio));

        // Domínio mudou (itens/notas/tipos/etc.) -> emite
        assert!(deve_emitir_mudou_lote_p1(10, 11, &base));

        // Versão 0 (indisponível) -> conservador, emite
        assert!(deve_emitir_mudou_lote_p1(0, 0, &base));

        // Conflito salvo -> emite mesmo se versão igual
        let com_conflito = ResultadoAplicacaoLote { conflitos_salvos: 1, ..base.clone() };
        assert!(deve_emitir_mudou_lote_p1(10, 10, &com_conflito));

        // Mudança de arquivo (novo/removido/conflito) -> emite
        let com_arquivo = ResultadoAplicacaoLote {
            arquivos_remotos_novos: vec!["u1".into()],
            ..base.clone()
        };
        assert!(deve_emitir_mudou_lote_p1(10, 10, &com_arquivo));
        let com_remocao = ResultadoAplicacaoLote {
            arquivos_removidos: vec!["u2".into()],
            ..base.clone()
        };
        assert!(deve_emitir_mudou_lote_p1(10, 10, &com_remocao));

        // Rename/move/dedup de arquivo em disco sem fila P2 ainda emite "mudou"
        let com_acao_disco = ResultadoAplicacaoLote {
            acoes_disco_aplicadas: 1,
            ..base
        };
        assert!(deve_emitir_mudou_lote_p1(10, 10, &com_acao_disco));
    }

    #[test]
    fn inserir_throttle_com_teto_limpa_expirados_e_respeita_limite() {
        let mut mapa: HashMap<u32, Instant> = HashMap::new();
        let agora = Instant::now();
        let antigo = agora.checked_sub(Duration::from_secs(120)).unwrap_or(agora);
        // Insere entradas expiradas até atingir o teto
        for k in 0..4 {
            mapa.insert(k, antigo);
        }
        inserir_throttle_com_teto(&mut mapa, 100, agora, 4, Duration::from_secs(60));
        // Todas as 4 expiradas foram limpas, sobrando apenas a nova
        assert_eq!(mapa.len(), 1);
        assert!(mapa.contains_key(&100));

        // Enche com entradas recentes até além do teto: nunca passa de `teto`
        for k in 101..110 {
            inserir_throttle_com_teto(&mut mapa, k, agora, 4, Duration::from_secs(60));
            assert!(mapa.len() <= 4);
        }
        assert_eq!(mapa.len(), 4);
        assert!(mapa.contains_key(&109));
    }

    #[test]
    fn ler_workspace_id_com_status_distingue_ausente_de_erro_transitorio_sqlite() {
        let dir = std::env::temp_dir().join(format!(
            "atelier-ws-id-status-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let caminho = dir.to_string_lossy().into_owned();

        // Sem banco no disco: confirmado ausente.
        assert_eq!(ler_workspace_id_com_status(&caminho), LeituraWorkspaceId::Ausente);

        // Cria o banco com `bancada_id` e coloca em modo rollback journal para simular lock exclusivo.
        let arq = workspace::banco_da(&caminho);
        let conn = Connection::open(&arq).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = DELETE;
             CREATE TABLE sync_meta (chave TEXT PRIMARY KEY, valor TEXT);
             INSERT INTO sync_meta (chave, valor) VALUES ('bancada_id', 'ws-teste-lock-1');",
        )
        .unwrap();
        assert_eq!(
            ler_workspace_id_com_status(&caminho),
            LeituraWorkspaceId::Encontrado("ws-teste-lock-1".into())
        );

        // Enquanto uma escrita segura BEGIN EXCLUSIVE, a leitura read-only estoura o busy_timeout
        // e deve devolver `ErroTransitorio`, nunca `Ausente`.
        conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        let res = ler_workspace_id_com_status(&caminho);
        assert!(
            matches!(res, LeituraWorkspaceId::ErroTransitorio(_)),
            "esperado ErroTransitorio sob lock exclusivo, veio: {res:?}"
        );
        conn.execute_batch("ROLLBACK;").unwrap();

        // Assim que o lock libera, volta a ler normalmente.
        assert_eq!(
            ler_workspace_id_com_status(&caminho),
            LeituraWorkspaceId::Encontrado("ws-teste-lock-1".into())
        );
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn tela_atencao_fail_closed_identidade_mtls_e_validacao_limites() {
        let tmp_a = PastaTemp::nova("ta-a");
        let tmp_b = PastaTemp::nova("ta-b");

        let (tx_a, mut rx_a) = broadcast::channel(64);
        let no_a = Arc::new(
            RedeGerente::novo(
                tmp_a.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::new(RwLock::new(Config::default())),
                tx_a,
            )
            .com_loopback_teste(true),
        );
        let info_a = no_a
            .criar_rede_pessoal("paulo".into(), vec!["127.0.0.1".into()], 0)
            .await
            .unwrap();

        let dados_pair = no_a
            .iniciar_pareamento(PapelDispositivo::Par, Vec::new())
            .await
            .unwrap();

        let (tx_b, mut rx_b) = broadcast::channel(64);
        let no_b = Arc::new(
            RedeGerente::novo(
                tmp_b.0.clone(),
                Arc::new(ChaveiroMemoria::novo()),
                Arc::new(RwLock::new(Config::default())),
                tx_b,
            )
            .com_loopback_teste(true),
        );
        let no_b_c = Arc::clone(&no_b);
        let qr_payload = dados_pair.qr_payload.clone();
        let h_entrar = tokio::spawn(async move {
            no_b_c
                .entrar_na_rede(ReqEntrarRede {
                    qr_payload: Some(qr_payload),
                    ..Default::default()
                })
                .await
        });

        let sessao_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_a.recv().await
                    && ev.get("evento").and_then(Value::as_str) == Some("pareamento_sas")
                    && ev.get("lado").and_then(Value::as_str) == Some("servidor")
                {
                    return ev["sessao_id"].as_str().unwrap().to_string();
                }
            }
        })
        .await
        .unwrap();
        no_a.confirmar_sas(&sessao_id, true).unwrap();
        let _ = h_entrar.await.unwrap().unwrap();

        // Aguarda conexão mTLS `Urgente` de `Par` ficar ativa em `no_a`.
        tokio::time::timeout(Duration::from_secs(5), async {
            while !no_a.tem_par_urgente_conectado() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();

        // Config do detector: leitura padrão + salvamento persistente
        assert_eq!(no_a.config_detector_tela(), ConfigDetectorTela::default());
        let salva = no_a
            .salvar_config_detector_tela(ConfigDetectorTela {
                habilitado: true,
                silencio_agente_segs: 15,
                detectar_urgencia_so: true,
                incluir_titulo_janela: false,
                regras: vec![],
            })
            .unwrap();
        assert_eq!(salva.silencio_agente_segs, 15);
        assert_eq!(no_a.config_detector_tela(), salva);

        // 1. Fail-closed: com `ConfigTelaRemota.habilitada == false` (padrão), nada é enviado.
        no_a.notificar_tela_atencao(
            Some("ws-1".into()),
            Some("conv-1".into()),
            "ep-bloqueado".into(),
            tela_detector::ORIGEM_TURNO_SILENCIOSO.into(),
            "Não deve sair".into(),
            true,
            60,
        );
        let recebeu_bloqueado = tokio::time::timeout(Duration::from_millis(250), async {
            loop {
                match rx_b.recv().await {
                    Ok(ev) if ev.get("evento").and_then(Value::as_str) == Some("tela_atencao") => {
                        return Some(ev);
                    }
                    Ok(_) => continue,
                    Err(_) => return None,
                }
            }
        })
        .await;
        assert!(
            recebeu_bloqueado.is_err(),
            "fail-closed violado: recebeu tela_atencao com tela_remota desligada: {recebeu_bloqueado:?}"
        );

        // 2. Habilita `ConfigTelaRemota` no emissor e envia `TelaAtencao`: receptor deriva identidade do `par_pub` mTLS.
        no_a.tela_salvar_config(ConfigTelaRemota {
            habilitada: true,
            ..Default::default()
        })
        .unwrap();

        no_a.notificar_tela_atencao(
            Some("ws-1".into()),
            Some("conv-1".into()),
            "ep-valido-1".into(),
            tela_detector::ORIGEM_TURNO_SILENCIOSO.into(),
            "Agente aguardando processo externo: pinentry".into(),
            true,
            60,
        );

        let ev_ok = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(ev) = rx_b.recv().await
                    && ev.get("evento").and_then(Value::as_str) == Some("tela_atencao")
                {
                    return ev;
                }
            }
        })
        .await
        .expect("receptor deveria emitir SSE evento tela_atencao");

        assert_eq!(ev_ok["acao"], "rede");
        assert_eq!(ev_ok["evento"], "tela_atencao");
        assert_eq!(ev_ok["device_id"], info_a.device_id);
        assert!(
            !ev_ok["device_nome"].as_str().unwrap_or_default().is_empty(),
            "device_nome deve vir do registro autenticado mTLS"
        );
        assert_eq!(ev_ok["workspace_id"], "ws-1");
        assert_eq!(ev_ok["conversa_uuid"], "conv-1");
        assert_eq!(ev_ok["episodio_id"], "ep-valido-1");
        assert_eq!(ev_ok["origem"], "turno_silencioso");
        assert_eq!(
            ev_ok["resumo"],
            "Agente aguardando processo externo: pinentry"
        );
        assert_eq!(ev_ok["ativo"], true);
        assert_eq!(ev_ok["ttl_segs"], 60);

        // 3. Receptor rejeita payload fora dos limites (ttl > 300 ou resumo > 120 chars).
        let senders_a = no_a.listar_canais_urgentes_normais();
        let (_, tx_raw) = senders_a.first().expect("canal urgente ativo");
        let msg_invalida = MensagemRpc::TelaAtencao {
            workspace_id: None,
            conversa_uuid: None,
            episodio_id: "ep-ttl-invalido".into(),
            origem: "janela_nativa".into(),
            resumo: "Excedendo TTL".into(),
            ativo: true,
            ttl_segs: 999,
        };
        let _ = tx_raw
            .send(serde_json::to_vec(&msg_invalida).unwrap())
            .await;

        let msg_resumo_grande = MensagemRpc::TelaAtencao {
            workspace_id: None,
            conversa_uuid: None,
            episodio_id: "ep-resumo-grande".into(),
            origem: "janela_nativa".into(),
            resumo: "X".repeat(MAX_RESUMO_CHARS + 10),
            ativo: true,
            ttl_segs: 30,
        };
        let _ = tx_raw
            .send(serde_json::to_vec(&msg_resumo_grande).unwrap())
            .await;

        let recebeu_invalido = tokio::time::timeout(Duration::from_millis(250), async {
            loop {
                match rx_b.recv().await {
                    Ok(ev) if ev.get("evento").and_then(Value::as_str) == Some("tela_atencao") => {
                        return Some(ev);
                    }
                    Ok(_) => continue,
                    Err(_) => return None,
                }
            }
        })
        .await;
        assert!(
            recebeu_invalido.is_err(),
            "receptor não deveria aceitar TelaAtencao fora dos limites: {recebeu_invalido:?}"
        );

        // 4. Emissor NUNCA envia `TelaAtencao` para `Companion` nem `Librarian`.
        let (tx_comp, mut rx_comp) = mpsc::channel(4);
        let (tx_lib, mut rx_lib) = mpsc::channel(4);
        let (d1, _) = watch::channel(false);
        let (d2, _) = watch::channel(false);
        {
            let mut mapa = no_a.conexoes.lock().unwrap();
            mapa.insert(
                [0xC1u8; 32],
                vec![ConexaoAtiva {
                    id: 9901,
                    canal: CanalTransporte::Urgente,
                    papel: PapelDispositivo::Companion,
                    rota: "lan".into(),
                    peer_addr: "127.0.0.1:9901".parse().unwrap(),
                    eh_cliente: false,
                    conectado_em: Instant::now(),
                    somente_renovacao: false,
                    tx_enviar: tx_comp,
                    derrubar_tx: d1,
                    handle: tokio::spawn(async {}),
                }],
            );
            mapa.insert(
                [0xB1u8; 32],
                vec![ConexaoAtiva {
                    id: 9902,
                    canal: CanalTransporte::Urgente,
                    papel: PapelDispositivo::Librarian,
                    rota: "lan".into(),
                    peer_addr: "127.0.0.1:9902".parse().unwrap(),
                    eh_cliente: false,
                    conectado_em: Instant::now(),
                    somente_renovacao: false,
                    tx_enviar: tx_lib,
                    derrubar_tx: d2,
                    handle: tokio::spawn(async {}),
                }],
            );
        }
        no_a.notificar_tela_atencao(
            None,
            None,
            "ep-so-par".into(),
            tela_detector::ORIGEM_JANELA_NATIVA.into(),
            "Janela urgente".into(),
            true,
            30,
        );
        assert!(rx_comp.try_recv().is_err(), "Companion não deve receber TelaAtencao");
        assert!(rx_lib.try_recv().is_err(), "Librarian não deve receber TelaAtencao");

        no_a.pausar_rede().await.unwrap();
        no_b.pausar_rede().await.unwrap();
    }
}
