//! Transporte da Rede Pessoal para o Companion Android. O aplicativo guarda os JSONs opacos no Keystore.

mod canal_urgente;
mod enderecos;
mod parear;
mod tela;
mod transferencia;
mod upload;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use atelier_rede_protocolo::rede::{CanalTransporte, ErroRede};
use atelier_rede_protocolo::rede::tela::QuadroTela;
use atelier_rede_protocolo::rede::transporte::{
    ConexaoAutenticada, MensagemControleRede, OpcoesTransporte, QuadroTransporte,
    conectar_canal_rede,
};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use canal_urgente::{CanalUrgente, ContextoCredenciaisVivo};
use parear::{EstadoLocal, IngressoEmEspera};
pub use parear::decodificar_qr_v1;
use tela::CanalTela;
pub use tela::{EventoTelaFfi, InfoMonitorFfi, SessaoTelaAbertaFfi, TileWebpFfi};
use transferencia::TransferenciaP0;

uniffi::setup_scaffolding!();

#[derive(uniffi::Record)]
pub struct QrPareamentoFfi {
    pub v: u8,
    pub fp_sha256: String,
    pub token: String,
    pub enderecos: Vec<String>,
}

/// Computador `Par` da Rede Pessoal conhecido pelo Companion (Multi-PC).
#[derive(Clone, uniffi::Record)]
pub struct ParRedeFfi {
    pub device_id: String,
    pub nome: String,
    pub enderecos: Vec<String>,
    /// `true` no computador que fez o pareamento (o que assinou o atestado do celular).
    pub mandatario: bool,
}

#[derive(uniffi::Record)]
pub struct EstadoPareadoFfi {
    pub estado_json: String,
    pub device_id: String,
    pub mandatario_nome: String,
    pub mandatario_device_id: String,
    pub vigencia_ate: i64,
    pub enderecos: Vec<String>,
    /// Todos os computadores `Par` ativos da rede, com os endereços guardados.
    pub pares: Vec<ParRedeFfi>,
}

/// Primeira etapa do ingresso direto: o SAS de 6 dígitos que o celular mostra enquanto o Paulo
/// confere e clica Aceitar no PC.
#[derive(uniffi::Record)]
pub struct DesafioIngressoFfi {
    pub sessao_id: String,
    pub sas: String,
    pub nome_servidor: String,
    pub endereco_resolvido: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
pub enum RotaConexaoFfi {
    Lan,
    Tailscale,
    Outra,
}

#[derive(uniffi::Record)]
pub struct InfoConexaoFfi {
    pub endereco: String,
    pub rota: RotaConexaoFfi,
    pub device_id: String,
    pub mandatario_nome: String,
    pub mandatario_device_id: String,
    pub vigencia_ate: i64,
}

/// Upload de anexo aberto no PC (`conversa_upload_iniciar_resp`), já validado.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UploadAnexoIniciado {
    pub upload_id: String,
    pub tamanho_chunk: u64,
    pub total_chunks: u64,
    /// Primeiro chunk que o PC ainda espera (retomada: chunks anteriores já foram recebidos).
    pub proximo_indice: u64,
    pub expira_em: i64,
}

/// Confirmação de um chunk (`conversa_upload_chunk_resp`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UploadAnexoChunkAck {
    pub upload_id: String,
    pub indice: u64,
    pub proximo_indice: u64,
    pub total_chunks: u64,
}

/// Anexo montado e conferido no PC (`conversa_upload_finalizar_resp`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UploadAnexoFinalizado {
    pub upload_id: String,
    pub nome: String,
    /// `"imagem"` ou `"arquivo"`.
    pub anexo_tipo: String,
    pub mime: Option<String>,
    pub tamanho_bytes: u64,
    pub sha256: String,
    pub expira_em: i64,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum ErroCompanionFfi {
    #[error("Não foi possível inicializar o transporte.")]
    FalhaLocal,
    #[error("O QR de pareamento não é válido.")]
    QrInvalido,
    #[error("O endereço de conexão não é válido.")]
    EnderecoInvalido,
    #[error("A identidade do Companion não é válida.")]
    IdentidadeInvalida,
    #[error("O estado de pareamento do Companion é inválido ou expirou.")]
    EstadoInvalido,
    #[error("O pareamento foi recusado ou a janela de pareamento foi fechada.")]
    PareamentoRecusado,
    #[error("Não foi possível autenticar uma conexão com o desktop nos endereços informados.")]
    ConexaoIndisponivel,
    #[error("A conexão com o desktop foi encerrada ou ainda não foi aberta.")]
    Desconectado,
    #[error("O prazo da operação com o desktop se esgotou.")]
    PrazoEsgotado,
    #[error("O quadro do transporte é inválido ou excede o limite de tamanho.")]
    QuadroInvalido,
    #[error("Os dados da transferência P0 são inválidos ou expiraram.")]
    TransferenciaInvalida,
    #[error("O desktop recusou a transferência P0.")]
    TransferenciaRecusada,
    #[error("Já há uma transferência P0 em andamento nesta conexão.")]
    TransferenciaEmAndamento,
    #[error("O PC recusou o pedido direto (recusado, ocupado, limite de pedidos ou sem permissão).")]
    IngressoRecusado,
    #[error("O pedido direto foi cancelado.")]
    IngressoCancelado,
    #[error("Não existe pedido direto em andamento com esse identificador.")]
    IngressoInexistente,
    #[error("{0}")]
    TelaRecusada(String),
    #[error("Os dados do upload do anexo são inválidos (tamanho, hash, nome ou identificador).")]
    UploadInvalido,
    /// O PC respondeu `ok: false`. O texto é `"<codigo>: <erro>"`, com o `codigo` estável do
    /// servidor antes do primeiro `": "` e a mensagem legível depois.
    #[error("{0}")]
    UploadRecusado(String),
    #[error("Este dispositivo foi revogado da Rede Pessoal. Pareie novamente para reconectar.")]
    DispositivoRevogado,
    #[error("O desktop recusou a autenticação com as chaves atuais deste dispositivo.")]
    AutenticacaoRecusada,
}

struct ConexaoAtiva {
    canal: Arc<CanalUrgente>,
    tarefa: JoinHandle<()>,
    par_device_id: String,
}

impl Drop for ConexaoAtiva {
    fn drop(&mut self) {
        self.tarefa.abort();
    }
}

#[derive(Default)]
struct EstadoSessao {
    geracao: u64,
    conexao: Option<ConexaoAtiva>,
}

struct SessaoTelaAtiva {
    canal: Arc<CanalTela>,
    tarefa: JoinHandle<()>,
}

impl Drop for SessaoTelaAtiva {
    fn drop(&mut self) {
        self.tarefa.abort();
    }
}

#[derive(Default)]
struct EstadoTela {
    geracao: u64,
    sessao: Option<SessaoTelaAtiva>,
}

/// Pedido direto registrado entre `iniciar_ingresso_direto` e `aguardar_aprovacao_ingresso`.
struct IngressoRegistrado {
    espera: Option<IngressoEmEspera>,
    cancelar: watch::Sender<bool>,
}

/// Métodos bloqueantes para uso em `Dispatchers.IO`. O I/O de rede roda num runtime próprio.
#[derive(uniffi::Object)]
pub struct SessaoTransporteFfi {
    estado: Mutex<EstadoSessao>,
    tela: Mutex<EstadoTela>,
    ingressos: Mutex<HashMap<String, IngressoRegistrado>>,
    identidade_json_cache: Mutex<Option<Zeroizing<String>>>,
    estado_atualizado_json: Arc<Mutex<Option<String>>>,
    runtime: Runtime,
    discagem: tokio::sync::Mutex<()>,
    discagem_tela: tokio::sync::Mutex<()>,
}

#[uniffi::export]
impl SessaoTransporteFfi {
    #[uniffi::constructor]
    pub fn nova() -> Result<Arc<Self>, ErroCompanionFfi> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| ErroCompanionFfi::FalhaLocal)?;
        Ok(Arc::new(Self {
            estado: Mutex::default(),
            tela: Mutex::default(),
            ingressos: Mutex::default(),
            identidade_json_cache: Mutex::default(),
            estado_atualizado_json: Arc::new(Mutex::default()),
            runtime,
            discagem: tokio::sync::Mutex::default(),
            discagem_tela: tokio::sync::Mutex::default(),
        }))
    }

    /// Informa a identidade local do Companion para permitir preenchimento retroativo da chave
    /// X25519 em estados legados (`estado_pareado.bin` sem `x25519`) durante recuperação de `K_rede`.
    pub fn informar_identidade_json(
        &self,
        identidade_json: String,
    ) -> Result<(), ErroCompanionFfi> {
        let identidade_json = Zeroizing::new(identidade_json);
        parear::validar_identidade_json(&identidade_json)?;
        *self
            .identidade_json_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(identidade_json);
        Ok(())
    }

    /// Retira e devolve o novo `estado_json` atualizado pela recuperação de `K_rede`/log/atestado
    /// (ou push ao vivo durante revogação de terceiro), se houve atualização pendente para persistir.
    pub fn tomar_estado_atualizado_json(&self) -> Option<String> {
        self.estado_atualizado_json
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    pub fn gerar_identidade_json(
        &self,
        nome_dispositivo: String,
    ) -> Result<String, ErroCompanionFfi> {
        parear::gerar_identidade(&nome_dispositivo)
    }

    pub fn parear_com_qr(
        &self,
        identidade_json: String,
        qr_texto: String,
        nome_dispositivo: String,
    ) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
        let identidade_json = Zeroizing::new(identidade_json);
        let qr_texto = Zeroizing::new(qr_texto);
        self.runtime.block_on(parear::parear(
            &identidade_json,
            &qr_texto,
            &nome_dispositivo,
        ))
    }

    /// Endereços de override substituem os do pareamento quando a lista é preenchida.
    /// Só autentica o computador que fez o pareamento (o mandatário). Para a rede inteira, `conectar_par`.
    pub fn conectar(
        &self,
        estado_json: String,
        enderecos_override: Vec<String>,
    ) -> Result<InfoConexaoFfi, ErroCompanionFfi> {
        let estado_json = Zeroizing::new(estado_json);
        let estado_local = EstadoLocal::de_json(&estado_json)?;
        let enderecos = if enderecos_override.is_empty() {
            estado_local.enderecos.clone()
        } else {
            enderecos_override
        };
        self.conectar_interno(&estado_local, Some(estado_local.mandatario_pub()), enderecos)
    }

    /// Conecta a um computador `Par` da Rede Pessoal (Multi-PC).
    ///
    /// - `par_device_id = Some(id)`: só esse computador autentica (o certificado/atestado dele é conferido
    ///   contra o `log_dispositivos`); endereços = `enderecos_override`, senão os guardados dele.
    /// - `par_device_id = None`: qualquer `Par` ativo e não revogado da mesma rede (`dono_id`), tentando os
    ///   endereços na ordem LAN → Tailscale → outra. O `InfoConexaoFfi` traz o computador efetivamente conectado.
    pub fn conectar_par(
        &self,
        estado_json: String,
        par_device_id: Option<String>,
        enderecos_override: Vec<String>,
    ) -> Result<InfoConexaoFfi, ErroCompanionFfi> {
        let estado_json = Zeroizing::new(estado_json);
        let estado_local = EstadoLocal::de_json(&estado_json)?;
        let (_, confianca) = estado_local.validar_para_conexao(None)?;
        let exigido = match par_device_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => Some(confianca.pub_do_par(id).ok_or(ErroCompanionFfi::EstadoInvalido)?),
            None => None,
        };
        let enderecos = if !enderecos_override.is_empty() {
            enderecos_override
        } else if let Some(id) = par_device_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let mut lista = estado_local.enderecos_de(id);
            if exigido == Some(estado_local.mandatario_pub()) {
                for e in &estado_local.enderecos {
                    if !lista.contains(e) {
                        lista.push(e.clone());
                    }
                }
            }
            lista
        } else {
            estado_local.todos_os_enderecos()
        };
        self.conectar_interno(&estado_local, exigido, enderecos)
    }

    /// Junta ao estado os endereços descobertos da rede (de `companion_hello_resp.pares_rede` ou de
    /// `companion_estado_rede.pares_rede`) e devolve o estado atualizado para o app persistir.
    pub fn atualizar_pares_estado_json(
        &self,
        estado_json: String,
        pares: Vec<ParRedeFfi>,
    ) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
        let estado_json = Zeroizing::new(estado_json);
        parear::atualizar_pares(&estado_json, &pares)
    }

    /// Ingresso direto, etapa 1: "bate na porta" do PC por nome ou IP (`host`, `host:porta`, IPv4, IPv6,
    /// DNS/mDNS/Tailscale; porta padrão 7478). Devolve o SAS de 6 dígitos para mostrar na tela enquanto
    /// o Paulo confere e clica Aceitar no PC. Nada secreto é recebido até a aprovação.
    pub fn iniciar_ingresso_direto(
        &self,
        identidade_json: String,
        host_ou_ip: String,
        nome_dispositivo: String,
    ) -> Result<DesafioIngressoFfi, ErroCompanionFfi> {
        let identidade_json = Zeroizing::new(identidade_json);
        let (desafio, espera) = self.runtime.block_on(parear::iniciar_ingresso(
            &identidade_json,
            &host_ou_ip,
            &nome_dispositivo,
        ))?;
        let (cancelar, _) = watch::channel(false);
        self.ingressos().insert(
            desafio.sessao_id.clone(),
            IngressoRegistrado {
                espera: Some(espera),
                cancelar,
            },
        );
        Ok(desafio)
    }

    /// Ingresso direto, etapa 2: espera o Aceitar/Recusar no PC (prazo alinhado ao TTL do pedido, 120 s)
    /// e devolve o estado pareado. `cancelar_ingresso_direto` interrompe a espera.
    pub fn aguardar_aprovacao_ingresso(
        &self,
        sessao_id: String,
    ) -> Result<EstadoPareadoFfi, ErroCompanionFfi> {
        let (espera, mut cancelado) = {
            let mut mapa = self.ingressos();
            let reg = mapa
                .get_mut(&sessao_id)
                .ok_or(ErroCompanionFfi::IngressoInexistente)?;
            let espera = reg.espera.take().ok_or(ErroCompanionFfi::IngressoInexistente)?;
            (espera, reg.cancelar.subscribe())
        };
        let resultado = self.runtime.block_on(async {
            if *cancelado.borrow() {
                return Err(ErroCompanionFfi::IngressoCancelado);
            }
            tokio::select! {
                r = parear::concluir_ingresso(espera) => r,
                _ = cancelado.wait_for(|c| *c) => Err(ErroCompanionFfi::IngressoCancelado),
            }
        });
        self.ingressos().remove(&sessao_id);
        resultado
    }

    /// Cancela o pedido direto: fecha a conexão com o PC (que libera o pedido pendente lá) e acorda
    /// `aguardar_aprovacao_ingresso`, se estiver esperando.
    pub fn cancelar_ingresso_direto(&self, sessao_id: String) {
        let mut mapa = self.ingressos();
        if let Some(reg) = mapa.get_mut(&sessao_id) {
            let _ = reg.cancelar.send(true);
            // Ainda não aguardando: soltar a espera fecha o socket agora.
            if reg.espera.take().is_some() {
                mapa.remove(&sessao_id);
            }
        }
    }

    /// Enfileira um quadro para escrita na sessão autenticada.
    pub fn enviar_quadro_urgente(&self, json: String) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal()?;
        self.runtime.block_on(canal.enviar(json))
    }

    pub fn receber_quadro_urgente(
        &self,
        timeout_ms: u32,
    ) -> Result<Option<String>, ErroCompanionFfi> {
        let canal = self.canal()?;
        self.runtime
            .block_on(canal.receber(Duration::from_millis(u64::from(timeout_ms))))
    }

    /// Consome o descritor de `conversa_arquivo_abrir_resp` via RPCs P0 no canal urgente.
    /// O despachante entrega somente as respostas desta transferência ao método.
    pub fn baixar_transferencia_p0(
        &self,
        transferencia_json: String,
    ) -> Result<Vec<u8>, ErroCompanionFfi> {
        let transferencia = TransferenciaP0::interpretar(&transferencia_json)?;
        let canal = self.canal()?;
        self.runtime.block_on(transferencia.baixar(&canal))
    }

    /// Abre um upload de anexo no PC (`conversa_upload_iniciar`). `sha256` é o hash hex do arquivo
    /// inteiro. Se o PC já tem parte do arquivo, `proximo_indice` indica de onde retomar.
    #[allow(clippy::too_many_arguments)]
    pub fn iniciar_upload_anexo(
        &self,
        bancada_id: String,
        conversa_uuid: String,
        geracao_esperada: u64,
        nome: String,
        mime: Option<String>,
        tamanho_bytes: u64,
        sha256: String,
    ) -> Result<UploadAnexoIniciado, ErroCompanionFfi> {
        let canal = self.canal()?;
        self.runtime.block_on(upload::iniciar(
            &canal,
            &bancada_id,
            &conversa_uuid,
            geracao_esperada,
            &nome,
            mime.as_deref(),
            tamanho_bytes,
            &sha256,
        ))
    }

    /// Envia um chunk (até 512 KiB) e devolve a confirmação do PC.
    pub fn enviar_chunk_upload_anexo(
        &self,
        upload_id: String,
        indice: u64,
        dados: Vec<u8>,
    ) -> Result<UploadAnexoChunkAck, ErroCompanionFfi> {
        let canal = self.canal()?;
        self.runtime
            .block_on(upload::enviar_chunk(&canal, &upload_id, indice, &dados))
    }

    /// Fecha o upload: o PC confere o SHA-256 do arquivo inteiro e devolve o anexo montado.
    pub fn finalizar_upload_anexo(
        &self,
        upload_id: String,
        geracao_esperada: u64,
    ) -> Result<UploadAnexoFinalizado, ErroCompanionFfi> {
        let canal = self.canal()?;
        self.runtime
            .block_on(upload::finalizar(&canal, &upload_id, geracao_esperada))
    }

    /// Descarta um upload em andamento no PC.
    pub fn cancelar_upload_anexo(&self, upload_id: String) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal()?;
        self.runtime.block_on(upload::cancelar(&canal, &upload_id))
    }

    pub fn desconectar(&self) {
        self.invalidar_conexao();
    }

    pub fn esta_conectado(&self) -> bool {
        self.estado()
            .conexao
            .as_ref()
            .is_some_and(|c| c.canal.conectado())
    }

    /// Abre o Portal Remoto de Tela (`CANAL_TELA = 0x03`, independente do canal urgente) no
    /// computador `par_device_id` escolhido ou, se omitido, no PC atualmente conectado (ou qualquer
    /// `Par` ativo da rede). A sessão nasce sempre em `"somente_ver"`.
    pub fn abrir_tela_remota(
        &self,
        estado_json: String,
        par_device_id: Option<String>,
        enderecos_override: Vec<String>,
        monitor_id: Option<String>,
        largura_max: u16,
        fps_max: u8,
    ) -> Result<SessaoTelaAbertaFfi, ErroCompanionFfi> {
        let estado_json = Zeroizing::new(estado_json);
        let estado_local = EstadoLocal::de_json(&estado_json)?;
        let (_, confianca_geral) = estado_local.validar_para(None)?;
        let alvo_id = par_device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.par_conectado_id());
        let exigido = match alvo_id.as_deref() {
            Some(id) => Some(
                confianca_geral
                    .pub_do_par(id)
                    .ok_or(ErroCompanionFfi::EstadoInvalido)?,
            ),
            None => None,
        };
        let enderecos_brutos = if !enderecos_override.is_empty() {
            enderecos_override
        } else if let Some(id) = alvo_id.as_deref() {
            let mut lista = estado_local.enderecos_de(id);
            if exigido == Some(estado_local.mandatario_pub()) {
                for e in &estado_local.enderecos {
                    if !lista.contains(e) {
                        lista.push(e.clone());
                    }
                }
            }
            lista
        } else {
            estado_local.todos_os_enderecos()
        };
        let enderecos = enderecos::ordenar(&enderecos_brutos)?;
        let (identidade, confianca) = estado_local.validar_para(exigido)?;
        let geracao = self.invalidar_tela();
        self.runtime.block_on(async {
            let _discagem = self.discagem_tela.lock().await;
            for endereco in enderecos {
                for addr in endereco.resolver().await {
                    if self.estado_tela().geracao != geracao {
                        return Err(ErroCompanionFfi::Desconectado);
                    }
                    let tentativa = tokio::time::timeout(
                        tela::PRAZO_CONEXAO_TELA,
                        conectar_canal_rede(
                            addr,
                            CanalTransporte::Tela,
                            &identidade,
                            &confianca,
                            OpcoesTransporte::default(),
                        ),
                    )
                    .await;
                    let Ok(Ok(conexao)) = tentativa else {
                        continue;
                    };
                    if conexao.somente_renovacao {
                        continue;
                    }
                    let par = confianca
                        .par(&conexao.par_pub)
                        .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
                    let hospedeiro_device_id = par.device_id.clone();
                    let (aberta, canal, tarefa) = CanalTela::abrir(
                        conexao,
                        hospedeiro_device_id,
                        monitor_id.clone(),
                        largura_max,
                        fps_max,
                    )
                    .await?;
                    let mut est = self.estado_tela();
                    if est.geracao != geracao {
                        tarefa.abort();
                        return Err(ErroCompanionFfi::Desconectado);
                    }
                    est.sessao = Some(SessaoTelaAtiva { canal, tarefa });
                    return Ok(aberta);
                }
            }
            Err(ErroCompanionFfi::ConexaoIndisponivel)
        })
    }

    pub fn receber_evento_tela(
        &self,
        timeout_ms: u32,
    ) -> Result<Option<EventoTelaFfi>, ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.receber(Duration::from_millis(u64::from(timeout_ms))))
    }

    pub fn enviar_ack_tela(&self, geracao: u64) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime.block_on(canal.enviar(QuadroTela::Ack { geracao }))
    }

    pub fn trocar_monitor_tela(&self, monitor_id: String) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.enviar(QuadroTela::TrocarMonitor { monitor_id }))
    }

    /// Devolve exatamente os bytes canônicos (`atelier-tela-controlar-v1\0` + campos) que o
    /// Companion assina via ECDSA P-256/SHA-256 para elevar a sessão de tela para `Controlar`.
    pub fn mensagem_elevar_controle_tela(
        &self,
        sessao_id: String,
        hospedeiro_device_id: String,
        companion_device_id: String,
        nonce_cliente: String,
        expira_em: i64,
    ) -> Vec<u8> {
        tela::mensagem_elevar_controle(
            &sessao_id,
            &hospedeiro_device_id,
            &companion_device_id,
            &nonce_cliente,
            expira_em,
        )
    }

    pub fn elevar_controle_tela(
        &self,
        nonce_cliente: String,
        expira_em: i64,
        chave_pub_spki_b64: String,
        assinatura_der_b64: String,
    ) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        let quadro = tela::montar_elevar_controle(
            nonce_cliente,
            expira_em,
            chave_pub_spki_b64,
            assinatura_der_b64,
        )?;
        self.runtime.block_on(canal.enviar(quadro))
    }

    pub fn rebaixar_ver_tela(&self) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime.block_on(canal.enviar(QuadroTela::RebaixarVer))
    }

    pub fn enviar_mouse_move_tela(&self, x_norm: f32, y_norm: f32) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.enviar(tela::quadro_mouse_move(x_norm, y_norm)))
    }

    pub fn enviar_mouse_botao_tela(
        &self,
        botao: u8,
        pressionado: bool,
        x_norm: f32,
        y_norm: f32,
    ) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.enviar(tela::quadro_mouse_botao(botao, pressionado, x_norm, y_norm)))
    }

    pub fn enviar_roda_tela(&self, dx: i16, dy: i16) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.enviar(tela::quadro_roda(dx, dy)))
    }

    pub fn enviar_tecla_tela(
        &self,
        codigo: String,
        pressionado: bool,
        mods: u8,
    ) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.enviar(tela::quadro_tecla(codigo, pressionado, mods)))
    }

    pub fn enviar_colar_texto_tela(&self, texto: String) -> Result<(), ErroCompanionFfi> {
        let canal = self.canal_tela()?;
        self.runtime
            .block_on(canal.enviar(tela::quadro_colar_texto(texto)))
    }

    pub fn fechar_tela_remota(&self) {
        let antiga = {
            let mut est = self.estado_tela();
            est.geracao = est.geracao.wrapping_add(1);
            est.sessao.take()
        };
        if let Some(sessao) = antiga {
            sessao.canal.tentar_encerrar();
            drop(sessao);
        }
    }
}

impl SessaoTransporteFfi {
    fn ingressos(&self) -> MutexGuard<'_, HashMap<String, IngressoRegistrado>> {
        self.ingressos.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn conectar_interno(
        &self,
        estado_inicial: &EstadoLocal,
        par_exigido: Option<[u8; 32]>,
        enderecos: Vec<String>,
    ) -> Result<InfoConexaoFfi, ErroCompanionFfi> {
        let enderecos = enderecos::ordenar(&enderecos)?;
        let mut estado_local = estado_inicial.clone();
        let mut estado_mudou = false;
        if estado_local.x25519.is_none()
            && let Some(id_json) = self
                .identidade_json_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|z| z.as_str().to_owned())
            && estado_local.preencher_x25519_de_identidade(&id_json)?
        {
            estado_mudou = true;
        }
        let (identidade, confianca) = estado_local.validar_para_conexao(par_exigido)?;
        let geracao = self.invalidar_conexao();
        self.runtime.block_on(async {
            let _discagem = self.discagem.lock().await;
            let mut alguma_recusa_auth = false;
            for endereco in enderecos {
                for addr in endereco.resolver().await {
                    if self.estado().geracao != geracao {
                        return Err(ErroCompanionFfi::Desconectado);
                    }
                    let tentativa = tokio::time::timeout(
                        Duration::from_secs(8),
                        conectar_canal_rede(
                            addr,
                            CanalTransporte::Urgente,
                            &identidade,
                            &confianca,
                            OpcoesTransporte::default(),
                        ),
                    )
                    .await;
                    let mut conexao = match tentativa {
                        Ok(Ok(c)) => c,
                        Ok(Err(ErroRede::AutenticacaoRecusada(_))) => {
                            alguma_recusa_auth = true;
                            continue;
                        }
                        Ok(Err(ErroRede::DispositivoRevogado(_))) => {
                            // O validador do cliente rejeitou o PC servidor (não este celular):
                            // segue tentando os outros endereços/PCs da Rede Pessoal.
                            continue;
                        }
                        _ => continue,
                    };

                    let mut quadros_pre_recebidos: Vec<String> = Vec::new();
                    let mut k_rede_avancou = false;
                    let estava_somente_renovacao = conexao.somente_renovacao;

                    // Executa Camada 0 (`CredenciaisSyncPedido -> CredenciaisSyncResposta`) no início
                    // de toda sessão Urgente para recuperar `K_rede`/log/atestado mesmo quando o
                    // atestado do servidor ainda não girou `cabeca_log.seq`.
                    {
                        let k_antes = estado_local.versao_k_rede();
                        let pedido = estado_local
                            .montar_credenciais_sync_pedido(estava_somente_renovacao)?;
                        let resp = Self::executar_roundtrip_credenciais(
                            &mut conexao,
                            &pedido,
                            &mut quadros_pre_recebidos,
                        )
                        .await;
                        match resp {
                            Ok(MensagemControleRede::CredenciaisSyncResposta {
                                eventos_log,
                                envelope_k_rede,
                                atestado_renovado,
                                ..
                            }) => {
                                let par_at_check = if conexao.bootstrap_catalogo {
                                    Some(&conexao.par_atestado)
                                } else {
                                    None
                                };
                                match estado_local.aplicar_credenciais_sync(
                                    &eventos_log,
                                    envelope_k_rede.as_ref(),
                                    atestado_renovado.as_ref(),
                                    par_at_check,
                                ) {
                                    Ok(mudou) => {
                                        if mudou {
                                            estado_mudou = true;
                                        }
                                        if estado_local.versao_k_rede() > k_antes {
                                            k_rede_avancou = true;
                                        }
                                    }
                                    Err(ErroCompanionFfi::DispositivoRevogado) => {
                                        if let Ok(novo_json) = estado_local.to_json() {
                                            *self
                                                .estado_atualizado_json
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()) = Some(novo_json);
                                        }
                                        return Err(ErroCompanionFfi::DispositivoRevogado);
                                    }
                                    Err(_) => {
                                        if estava_somente_renovacao || conexao.bootstrap_catalogo {
                                            continue;
                                        }
                                    }
                                }
                            }
                            Ok(_) | Err(_) => {
                                if estava_somente_renovacao || conexao.bootstrap_catalogo {
                                    continue;
                                }
                            }
                        }
                    }

                    if estado_mudou
                        && let Ok(novo_json) = estado_local.to_json()
                    {
                        *self
                            .estado_atualizado_json
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(novo_json);
                    }

                    // Se estava em `somente_renovacao` ou recebeu nova `K_rede`, reabre
                    // imediatamente uma conexão normal no mesmo endereço já com atestado + K_rede novos!
                    let (conexao_final, identidade_final, confianca_final, quadros_finais) =
                        if estava_somente_renovacao || k_rede_avancou {
                            drop(conexao);
                            let (id_novo, conf_novo) = estado_local.validar_para(par_exigido)?;
                            let recon = tokio::time::timeout(
                                Duration::from_secs(8),
                                conectar_canal_rede(
                                    addr,
                                    CanalTransporte::Urgente,
                                    &id_novo,
                                    &conf_novo,
                                    OpcoesTransporte::default(),
                                ),
                            )
                            .await;
                            match recon {
                                Ok(Ok(c_nova))
                                    if !c_nova.somente_renovacao && !c_nova.bootstrap_catalogo =>
                                {
                                    (c_nova, id_novo, conf_novo, Vec::new())
                                }
                                Ok(Err(ErroRede::AutenticacaoRecusada(_))) => {
                                    alguma_recusa_auth = true;
                                    continue;
                                }
                                Ok(Err(ErroRede::DispositivoRevogado(_))) => {
                                    // O validador do cliente rejeitou o PC servidor (não este celular):
                                    // segue tentando os outros endereços/PCs da Rede Pessoal.
                                    continue;
                                }
                                _ => continue,
                            }
                        } else {
                            let (id_pos, conf_pos) = estado_local.validar_para(par_exigido)?;
                            (conexao, id_pos, conf_pos, quadros_pre_recebidos)
                        };

                    let companion = confianca_final
                        .companion(&identidade_final.device_pub())
                        .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
                    let par = confianca_final
                        .par(&conexao_final.par_pub)
                        .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
                    let (par_nome, par_device_id) = (par.nome.clone(), par.device_id.clone());
                    let mut estado = self.estado();
                    if estado.geracao != geracao {
                        return Err(ErroCompanionFfi::Desconectado);
                    }
                    let ctx_cred = Arc::new(ContextoCredenciaisVivo {
                        estado_local: Mutex::new(estado_local.clone()),
                        estado_atualizado_json: Arc::clone(&self.estado_atualizado_json),
                    });
                    let (canal, tarefa) = CanalUrgente::abrir_com_credenciais(
                        conexao_final,
                        Some(ctx_cred),
                        quadros_finais,
                    );
                    estado.conexao = Some(ConexaoAtiva {
                        canal,
                        tarefa,
                        par_device_id: par_device_id.clone(),
                    });
                    return Ok(InfoConexaoFfi {
                        endereco: addr.to_string(),
                        rota: enderecos::rota(addr.ip()),
                        device_id: companion.device_id.clone(),
                        mandatario_nome: par_nome,
                        mandatario_device_id: par_device_id,
                        vigencia_ate: identidade_final.atestado.expira_em,
                    });
                }
            }
            if alguma_recusa_auth {
                Err(ErroCompanionFfi::AutenticacaoRecusada)
            } else {
                Err(ErroCompanionFfi::ConexaoIndisponivel)
            }
        })
    }

    async fn executar_roundtrip_credenciais<S>(
        conexao: &mut ConexaoAutenticada<S>,
        pedido: &MensagemControleRede,
        quadros_pre_recebidos: &mut Vec<String>,
    ) -> Result<MensagemControleRede, ErroCompanionFfi>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let bytes = serde_json::to_vec(pedido).map_err(|_| ErroCompanionFfi::FalhaLocal)?;
        tokio::time::timeout(
            Duration::from_secs(5),
            conexao.enviar_quadro(&QuadroTransporte::Dados(bytes)),
        )
        .await
        .map_err(|_| ErroCompanionFfi::PrazoEsgotado)?
        .map_err(|_| ErroCompanionFfi::Desconectado)?;

        let prazo = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let quadro = tokio::time::timeout_at(prazo, conexao.receber_quadro())
                .await
                .map_err(|_| ErroCompanionFfi::PrazoEsgotado)?
                .map_err(|_| ErroCompanionFfi::Desconectado)?;
            match quadro {
                QuadroTransporte::Ping(seq) => {
                    let _ = conexao.enviar_quadro(&QuadroTransporte::Pong(seq)).await;
                }
                QuadroTransporte::Pong(_) => {}
                QuadroTransporte::Dados(dados) => {
                    let Ok(texto) = String::from_utf8(dados) else {
                        continue;
                    };
                    if let Ok(msg) = serde_json::from_str::<MensagemControleRede>(&texto) {
                        match msg {
                            MensagemControleRede::CredenciaisSyncResposta { .. } => return Ok(msg),
                            MensagemControleRede::ErroControle { .. } => {
                                return Err(ErroCompanionFfi::ConexaoIndisponivel);
                            }
                            _ => {}
                        }
                    }
                    if quadros_pre_recebidos.len() < 32 {
                        quadros_pre_recebidos.push(texto);
                    }
                }
            }
        }
    }

    fn estado(&self) -> MutexGuard<'_, EstadoSessao> {
        self.estado.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn canal(&self) -> Result<Arc<CanalUrgente>, ErroCompanionFfi> {
        self.estado()
            .conexao
            .as_ref()
            .map(|c| Arc::clone(&c.canal))
            .ok_or(ErroCompanionFfi::Desconectado)
    }

    fn invalidar_conexao(&self) -> u64 {
        let mut estado = self.estado();
        estado.geracao = estado.geracao.wrapping_add(1);
        estado.conexao = None;
        estado.geracao
    }

    fn par_conectado_id(&self) -> Option<String> {
        self.estado()
            .conexao
            .as_ref()
            .filter(|c| c.canal.conectado())
            .map(|c| c.par_device_id.clone())
    }

    fn estado_tela(&self) -> MutexGuard<'_, EstadoTela> {
        self.tela.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn canal_tela(&self) -> Result<Arc<CanalTela>, ErroCompanionFfi> {
        self.estado_tela()
            .sessao
            .as_ref()
            .map(|s| Arc::clone(&s.canal))
            .ok_or(ErroCompanionFfi::Desconectado)
    }

    fn invalidar_tela(&self) -> u64 {
        let mut est = self.estado_tela();
        est.geracao = est.geracao.wrapping_add(1);
        est.sessao = None;
        est.geracao
    }
}
