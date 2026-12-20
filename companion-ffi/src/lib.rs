//! Transporte da Rede Pessoal para o Companion Android. O aplicativo guarda os JSONs opacos no Keystore.

mod canal_urgente;
mod enderecos;
mod parear;
mod transferencia;

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use atelier_rede_protocolo::rede::CanalTransporte;
use atelier_rede_protocolo::rede::transporte::{OpcoesTransporte, conectar_canal_rede};
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use canal_urgente::CanalUrgente;
use parear::EstadoLocal;
pub use parear::decodificar_qr_v1;
use transferencia::TransferenciaP0;

uniffi::setup_scaffolding!();

#[derive(uniffi::Record)]
pub struct QrPareamentoFfi {
    pub v: u8,
    pub fp_sha256: String,
    pub token: String,
    pub enderecos: Vec<String>,
}

#[derive(uniffi::Record)]
pub struct EstadoPareadoFfi {
    pub estado_json: String,
    pub device_id: String,
    pub mandatario_nome: String,
    pub mandatario_device_id: String,
    pub vigencia_ate: i64,
    pub enderecos: Vec<String>,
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
}

struct ConexaoAtiva {
    canal: Arc<CanalUrgente>,
    tarefa: JoinHandle<()>,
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

/// Métodos bloqueantes para uso em `Dispatchers.IO`. O I/O de rede roda num runtime próprio.
#[derive(uniffi::Object)]
pub struct SessaoTransporteFfi {
    estado: Mutex<EstadoSessao>,
    runtime: Runtime,
    discagem: tokio::sync::Mutex<()>,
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
            runtime,
            discagem: tokio::sync::Mutex::default(),
        }))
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
    pub fn conectar(
        &self,
        estado_json: String,
        enderecos_override: Vec<String>,
    ) -> Result<InfoConexaoFfi, ErroCompanionFfi> {
        let estado_json = Zeroizing::new(estado_json);
        let estado_local = EstadoLocal::de_json(&estado_json)?;
        let enderecos = enderecos::ordenar(if enderecos_override.is_empty() {
            &estado_local.enderecos
        } else {
            &enderecos_override
        })?;
        let (identidade, confianca) = estado_local.validar()?;
        let mandatario = confianca
            .mandatario()
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
        let companion = confianca
            .companion(&identidade.device_pub())
            .map_err(|_| ErroCompanionFfi::EstadoInvalido)?;
        let geracao = self.invalidar_conexao();
        self.runtime.block_on(async {
            let _discagem = self.discagem.lock().await;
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
                    if let Ok(Ok(conexao)) = tentativa
                        && !conexao.somente_renovacao
                    {
                        let mut estado = self.estado();
                        if estado.geracao != geracao {
                            return Err(ErroCompanionFfi::Desconectado);
                        }
                        let (canal, tarefa) = CanalUrgente::abrir(conexao);
                        estado.conexao = Some(ConexaoAtiva { canal, tarefa });
                        return Ok(InfoConexaoFfi {
                            endereco: addr.to_string(),
                            rota: enderecos::rota(addr.ip()),
                            device_id: companion.device_id.clone(),
                            mandatario_nome: mandatario.nome.clone(),
                            mandatario_device_id: mandatario.device_id.clone(),
                            vigencia_ate: identidade.atestado.expira_em,
                        });
                    }
                }
            }
            Err(ErroCompanionFfi::ConexaoIndisponivel)
        })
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

    pub fn desconectar(&self) {
        self.invalidar_conexao();
    }

    pub fn esta_conectado(&self) -> bool {
        self.estado()
            .conexao
            .as_ref()
            .is_some_and(|c| c.canal.conectado())
    }
}

impl SessaoTransporteFfi {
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
}
