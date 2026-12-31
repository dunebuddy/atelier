use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex as MutexSync, MutexGuard};
use std::time::Duration;

use atelier_rede_protocolo::rede::transporte::{
    ConexaoAutenticada, ConfigHeartbeat, LIMITE_FRAME_PADRAO, MensagemControleRede,
    executar_loop_heartbeat,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, Notify, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::ErroCompanionFfi;
use crate::parear::EstadoLocal;

const CAPACIDADE_CANAL_REDE: usize = 256;
const CAPACIDADE_FILA_QUADROS: usize = 512;
const MAX_ATRASOS_PENDENTES: usize = 64;
const PRAZO_ENVIO: Duration = Duration::from_secs(5);
/// Prazo da resposta de um RPC de upload (rede móvel/Tailscale; o PC calcula SHA-256 do chunk e,
/// no `finalizar`, do arquivo inteiro). Vale depois de o quadro já ter entrado na fila de envio.
const PRAZO_RESPOSTA_UPLOAD: Duration = Duration::from_secs(15);
/// Tipos de resposta do upload chunked. Têm roteamento próprio por `request_uuid` e nunca entram
/// na fila genérica de eventos (uma resposta tardia, depois de timeout/cancelamento, é descartada).
const TIPOS_RESPOSTA_UPLOAD: [&str; 4] = [
    "conversa_upload_iniciar_resp",
    "conversa_upload_chunk_resp",
    "conversa_upload_finalizar_resp",
    "conversa_upload_cancelar_resp",
];
const PRAZO_VAGA_CRITICA: Duration = Duration::from_secs(2);
const PRAZO_DRENAGEM_ENCERRAMENTO: Duration = Duration::from_millis(100);

#[derive(Deserialize)]
struct Cabecalho {
    tipo: String,
    #[serde(default)]
    request_uuid: Option<String>,
}

#[derive(Deserialize)]
struct MetaStreaming {
    // Contrato de fio v0.7.5 usa `bancada_id`; aceitamos `workspace_id` como alias por defesa.
    #[serde(default, rename = "bancada_id", alias = "workspace_id")]
    workspace_id: Option<String>,
    #[serde(default)]
    conversa_uuid: Option<String>,
    #[serde(default)]
    mandatario_geracao: Option<i64>,
    #[serde(default)]
    op: Option<String>,
    #[serde(default)]
    evento: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct IdentidadeConversa {
    workspace_id: String,
    conversa_uuid: String,
}

#[derive(Clone, Debug)]
struct InfoStreaming {
    conversa: IdentidadeConversa,
    mandatario_geracao: i64,
}

#[derive(Clone, Debug)]
enum ClasseQuadro {
    ConversaStreamingDescartavel(Option<InfoStreaming>),
    ConversaStreamingAtrasou(Option<IdentidadeConversa>),
    TerminalSaida,
    Critico,
}

struct EntradaFila {
    json: String,
    classe: ClasseQuadro,
}

impl EntradaFila {
    fn nova(tipo: &str, json: String) -> Self {
        let classe = classificar_quadro(tipo, &json);
        Self { json, classe }
    }

    fn atrasou_sintetico(info: InfoStreaming) -> Self {
        let json = montar_quadro_atrasou(&info);
        Self {
            json,
            classe: ClasseQuadro::ConversaStreamingAtrasou(Some(info.conversa)),
        }
    }
}

fn classificar_quadro(tipo: &str, json: &str) -> ClasseQuadro {
    match tipo {
        "conversa_streaming" => {
            let Ok(meta) = serde_json::from_str::<MetaStreaming>(json) else {
                return ClasseQuadro::ConversaStreamingDescartavel(None);
            };
            let op = op_streaming_efetiva(&meta);
            let conversa = match (meta.workspace_id, meta.conversa_uuid) {
                (Some(w), Some(c)) if !w.is_empty() && !c.is_empty() => Some(IdentidadeConversa {
                    workspace_id: w,
                    conversa_uuid: c,
                }),
                _ => None,
            };
            match op {
                "atrasou" => ClasseQuadro::ConversaStreamingAtrasou(conversa),
                "delta" | "tudo" => ClasseQuadro::ConversaStreamingDescartavel(conversa.map(
                    |conversa| InfoStreaming {
                        conversa,
                        mandatario_geracao: meta.mandatario_geracao.unwrap_or(0),
                    },
                )),
                _ => ClasseQuadro::Critico,
            }
        }
        "companion_terminal_saida" => ClasseQuadro::TerminalSaida,
        _ => ClasseQuadro::Critico,
    }
}

fn op_streaming_efetiva(meta: &MetaStreaming) -> &'static str {
    if let Some(op) = meta.op.as_deref() {
        return match op {
            "atrasou" | "lag" => "atrasou",
            "tudo" => "tudo",
            "delta" => "delta",
            _ => "outra",
        };
    }
    match meta
        .evento
        .as_ref()
        .and_then(|ev| ev.get("op"))
        .and_then(Value::as_str)
    {
        Some("atrasou" | "lag") => "atrasou",
        Some("tudo") => "tudo",
        // No formato nativo do desktop (`gerente.rs`), `op` fica em `evento.op` (`ev`, `meta`,
        // `fim`...) e o Kotlin (`OpStreaming.doEvento`) trata tudo que não é `tudo`/`atrasou`
        // como `delta`.
        _ => "delta",
    }
}

fn montar_quadro_atrasou(info: &InfoStreaming) -> String {
    json!({
        "tipo": "conversa_streaming",
        "bancada_id": info.conversa.workspace_id,
        "conversa_uuid": info.conversa.conversa_uuid,
        "mandatario_geracao": info.mandatario_geracao,
        "op": "atrasou",
        "evento": {},
    })
    .to_string()
}

#[derive(Default)]
struct EstadoFila {
    quadros: VecDeque<EntradaFila>,
    /// Avisos sintéticos de `atrasou` adiados quando todos os 512 slots estão ocupados por
    /// quadros críticos. Garantem que o consumidor sempre saiba que houve perda sem descartar
    /// nenhum quadro crítico.
    atrasos_pendentes: VecDeque<InfoStreaming>,
    fechada: bool,
}

impl EstadoFila {
    fn tem_atrasou_para(&self, conversa: &IdentidadeConversa) -> bool {
        self.quadros.iter().any(|e| {
            matches!(
                &e.classe,
                ClasseQuadro::ConversaStreamingAtrasou(Some(c)) if c == conversa
            )
        }) || self
            .atrasos_pendentes
            .iter()
            .any(|info| &info.conversa == conversa)
    }

    fn registrar_atraso_pendente(&mut self, info: InfoStreaming) {
        if self.tem_atrasou_para(&info.conversa) {
            return;
        }
        if self.atrasos_pendentes.len() < MAX_ATRASOS_PENDENTES {
            self.atrasos_pendentes.push_back(info);
        }
    }

    fn encontrar_descartavel(&self) -> Option<usize> {
        self.quadros
            .iter()
            .position(|e| matches!(e.classe, ClasseQuadro::ConversaStreamingDescartavel(_)))
            .or_else(|| {
                self.quadros
                    .iter()
                    .position(|e| matches!(e.classe, ClasseQuadro::TerminalSaida))
            })
    }

    fn retirar(&mut self) -> Retirada {
        if let Some(entrada) = self.quadros.pop_front() {
            return Retirada::Quadro(entrada.json);
        }
        if let Some(info) = self.atrasos_pendentes.pop_front() {
            return Retirada::Quadro(montar_quadro_atrasou(&info));
        }
        if self.fechada {
            Retirada::Fechada
        } else {
            Retirada::Vazia
        }
    }

    /// Tenta enfileirar `entrada` preservando quadros críticos e deduplicando `atrasou`.
    /// Só devolve `SemVaga` se `entrada` for crítica e todos os 512 slots estiverem ocupados
    /// por quadros não descartáveis.
    fn tentar_enfileirar(&mut self, entrada: EntradaFila) -> ResultadoEnfileirar {
        if self.fechada {
            return ResultadoEnfileirar::Fechada;
        }
        if self.quadros.len() < CAPACIDADE_FILA_QUADROS {
            self.quadros.push_back(entrada);
            return ResultadoEnfileirar::Enfileirado;
        }

        if let Some(idx) = self.encontrar_descartavel() {
            let descartado = self.quadros.remove(idx).expect("índice válido na fila");
            if let ClasseQuadro::ConversaStreamingDescartavel(Some(info)) = descartado.classe {
                let entrada_ja_cobre = matches!(
                    &entrada.classe,
                    ClasseQuadro::ConversaStreamingAtrasou(Some(c)) if *c == info.conversa
                );
                if !entrada_ja_cobre && !self.tem_atrasou_para(&info.conversa) {
                    if let Some(outro_idx) = self.encontrar_descartavel() {
                        // Substitui o quadro descartado pelo `atrasou` sintético no ponto da lacuna
                        // e abre vaga descartando o próximo quadro descartável mais antigo.
                        self.quadros
                            .insert(idx, EntradaFila::atrasou_sintetico(info));
                        let idx_ajustado = if outro_idx >= idx {
                            outro_idx + 1
                        } else {
                            outro_idx
                        };
                        if let Some(segundo) = self.quadros.remove(idx_ajustado)
                            && let ClasseQuadro::ConversaStreamingDescartavel(Some(info2)) =
                                segundo.classe
                        {
                            self.registrar_atraso_pendente(info2);
                        }
                        self.quadros.push_back(entrada);
                        return ResultadoEnfileirar::Enfileirado;
                    }
                    // Era o único descartável da fila (os outros 511 são críticos).
                    match entrada.classe {
                        ClasseQuadro::ConversaStreamingDescartavel(info_novo) => {
                            self.quadros
                                .insert(idx, EntradaFila::atrasou_sintetico(info));
                            if let Some(info_novo) = info_novo {
                                self.registrar_atraso_pendente(info_novo);
                            }
                            return ResultadoEnfileirar::Enfileirado;
                        }
                        ClasseQuadro::TerminalSaida => {
                            self.quadros
                                .insert(idx, EntradaFila::atrasou_sintetico(info));
                            return ResultadoEnfileirar::Enfileirado;
                        }
                        ClasseQuadro::ConversaStreamingAtrasou(_) | ClasseQuadro::Critico => {
                            self.registrar_atraso_pendente(info);
                            self.quadros.push_back(entrada);
                            return ResultadoEnfileirar::Enfileirado;
                        }
                    }
                }
            }
            self.quadros.push_back(entrada);
            return ResultadoEnfileirar::Enfileirado;
        }

        // Todos os 512 quadros da fila são críticos ou `atrasou`.
        match entrada.classe {
            ClasseQuadro::ConversaStreamingDescartavel(info_novo) => {
                if let Some(info_novo) = info_novo {
                    self.registrar_atraso_pendente(info_novo);
                }
                ResultadoEnfileirar::Enfileirado
            }
            ClasseQuadro::TerminalSaida => ResultadoEnfileirar::Enfileirado,
            ClasseQuadro::ConversaStreamingAtrasou(Some(ref conv))
                if self.tem_atrasou_para(conv) =>
            {
                ResultadoEnfileirar::Enfileirado
            }
            ClasseQuadro::ConversaStreamingAtrasou(_) | ClasseQuadro::Critico => {
                ResultadoEnfileirar::SemVaga(entrada)
            }
        }
    }
}

enum Retirada {
    Quadro(String),
    Vazia,
    Fechada,
}

enum ResultadoEnfileirar {
    Enfileirado,
    SemVaga(EntradaFila),
    Fechada,
}

struct FilaQuadros {
    estado: MutexSync<EstadoFila>,
    notificar_leitor: Notify,
    notificar_vaga: Notify,
}

impl FilaQuadros {
    fn nova() -> Arc<Self> {
        Arc::new(Self {
            estado: MutexSync::new(EstadoFila {
                quadros: VecDeque::with_capacity(64),
                atrasos_pendentes: VecDeque::new(),
                fechada: false,
            }),
            notificar_leitor: Notify::new(),
            notificar_vaga: Notify::new(),
        })
    }

    fn estado(&self) -> MutexGuard<'_, EstadoFila> {
        self.estado.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fechar(&self) {
        {
            let mut estado = self.estado();
            estado.fechada = true;
        }
        self.notificar_leitor.notify_waiters();
        self.notificar_vaga.notify_waiters();
    }

    fn tentar_retirar(&self) -> Retirada {
        let retirada = self.estado().retirar();
        if matches!(retirada, Retirada::Quadro(_)) {
            self.notificar_vaga.notify_waiters();
        }
        retirada
    }

    async fn aguardar_proximo(&self) -> Option<String> {
        loop {
            let notificado = self.notificar_leitor.notified();
            tokio::pin!(notificado);
            // Registra o interesse antes de ler o mutex para impedir perda de notificação.
            notificado.as_mut().enable();
            match self.tentar_retirar() {
                Retirada::Quadro(json) => return Some(json),
                Retirada::Fechada => return None,
                Retirada::Vazia => {}
            }
            notificado.await;
        }
    }

    fn tentar_enfileirar_agora(&self, entrada: EntradaFila) -> ResultadoEnfileirar {
        let resultado = self.estado().tentar_enfileirar(entrada);
        if matches!(resultado, ResultadoEnfileirar::Enfileirado) {
            self.notificar_leitor.notify_waiters();
        }
        resultado
    }

    async fn enfileirar(&self, mut entrada: EntradaFila) -> bool {
        entrada = match self.tentar_enfileirar_agora(entrada) {
            ResultadoEnfileirar::Enfileirado => return true,
            ResultadoEnfileirar::Fechada => return false,
            ResultadoEnfileirar::SemVaga(e) => e,
        };
        let limite = tokio::time::Instant::now() + PRAZO_VAGA_CRITICA;
        loop {
            let vaga = self.notificar_vaga.notified();
            tokio::pin!(vaga);
            vaga.as_mut().enable();
            entrada = match self.tentar_enfileirar_agora(entrada) {
                ResultadoEnfileirar::Enfileirado => return true,
                ResultadoEnfileirar::Fechada => return false,
                ResultadoEnfileirar::SemVaga(e) => e,
            };
            if tokio::time::timeout_at(limite, vaga).await.is_err() {
                return matches!(
                    self.tentar_enfileirar_agora(entrada),
                    ResultadoEnfileirar::Enfileirado
                );
            }
        }
    }
}

struct FecharAoSair(Arc<FilaQuadros>);

impl Drop for FecharAoSair {
    fn drop(&mut self) {
        self.0.fechar();
    }
}

type RespostaP0 = Arc<MutexSync<Option<(String, oneshot::Sender<String>)>>>;
/// Respostas de upload pendentes, por `request_uuid`. Vários RPCs podem esperar ao mesmo tempo.
type RespostasUpload = Arc<MutexSync<HashMap<String, oneshot::Sender<String>>>>;

/// Ao cair (fim normal, erro de transporte ou `abort` da tarefa), descarta todos os `Sender`
/// pendentes: cada RPC de upload à espera acorda na hora com `Desconectado`.
struct AcordarUploadsAoSair(RespostasUpload);

impl Drop for AcordarUploadsAoSair {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

pub(crate) struct CanalUrgente {
    tx: mpsc::Sender<Vec<u8>>,
    fila: Arc<FilaQuadros>,
    vida: watch::Receiver<()>,
    resposta_p0: RespostaP0,
    respostas_upload: RespostasUpload,
    pub transferencia: Mutex<()>,
}

pub(crate) struct ContextoCredenciaisVivo {
    pub estado_local: MutexSync<EstadoLocal>,
    pub estado_atualizado_json: Arc<MutexSync<Option<String>>>,
}

impl CanalUrgente {
    #[cfg(test)]
    pub(crate) fn abrir<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        conexao: ConexaoAutenticada<S>,
    ) -> (Arc<Self>, JoinHandle<()>) {
        Self::abrir_com_credenciais(conexao, None, Vec::new())
    }

    pub(crate) fn abrir_com_credenciais<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        conexao: ConexaoAutenticada<S>,
        credenciais: Option<Arc<ContextoCredenciaisVivo>>,
        quadros_iniciais: Vec<String>,
    ) -> (Arc<Self>, JoinHandle<()>) {
        let (tx, tx_rede) = mpsc::channel(CAPACIDADE_CANAL_REDE);
        let (rx_rede, rx) = mpsc::channel(CAPACIDADE_CANAL_REDE);
        let fila = FilaQuadros::nova();
        let (vida_tx, vida) = watch::channel(());
        let resposta_p0 = RespostaP0::default();
        let respostas_upload = RespostasUpload::default();
        let canal = Arc::new(Self {
            tx,
            fila: Arc::clone(&fila),
            vida,
            resposta_p0: Arc::clone(&resposta_p0),
            respostas_upload: Arc::clone(&respostas_upload),
            transferencia: Mutex::new(()),
        });
        let limite = conexao.limite_frame;
        let tarefa = tokio::spawn(async move {
            // Ordem de drop (LIFO): `_vida` cai antes de `_fechar`, garantindo que `conectado()`
            // já seja `false` no instante em que `fechar()` acordar consumidores em `receber()`.
            let _fechar = FecharAoSair(Arc::clone(&fila));
            let _vida = vida_tx;
            let _uploads = AcordarUploadsAoSair(Arc::clone(&respostas_upload));
            for json_init in quadros_iniciais {
                if let Ok(cab) = serde_json::from_str::<Cabecalho>(&json_init)
                    && !cab.tipo.is_empty()
                    && cab.tipo != "credenciais_sync_resposta"
                {
                    let entrada = EntradaFila::nova(&cab.tipo, json_init);
                    if !fila.enfileirar(entrada).await {
                        return;
                    }
                }
            }
            let mut dist = std::pin::pin!(distribuir_quadros(
                rx,
                fila,
                resposta_p0,
                respostas_upload,
                credenciais,
            ));
            let mut hb = std::pin::pin!(executar_loop_heartbeat(
                conexao.into_inner(),
                limite,
                ConfigHeartbeat::default(),
                tx_rede,
                rx_rede,
            ));
            tokio::select! {
                biased;
                _ = &mut dist => {}
                _ = &mut hb => {
                    // Transporte encerrou (ex.: fechamento TCP): drena brevemente os quadros que
                    // já haviam chegado em `rx` antes de fechar a fila.
                    let _ = tokio::time::timeout(PRAZO_DRENAGEM_ENCERRAMENTO, &mut dist).await;
                }
            }
        });
        (canal, tarefa)
    }

    pub(crate) fn conectado(&self) -> bool {
        self.vida.has_changed().is_ok()
    }

    pub(crate) async fn enviar(&self, json: String) -> Result<(), ErroCompanionFfi> {
        // Um byte do limite pertence à tag Dados do transporte.
        if json.len() >= LIMITE_FRAME_PADRAO || !quadro_valido(&json) {
            return Err(ErroCompanionFfi::QuadroInvalido);
        }
        match tokio::time::timeout(PRAZO_ENVIO, self.tx.send(json.into_bytes())).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(ErroCompanionFfi::Desconectado),
            Err(_) if !self.conectado() => Err(ErroCompanionFfi::Desconectado),
            Err(_) => Err(ErroCompanionFfi::PrazoEsgotado),
        }
    }

    pub(crate) async fn receber(
        &self,
        prazo: Duration,
    ) -> Result<Option<String>, ErroCompanionFfi> {
        match self.fila.tentar_retirar() {
            Retirada::Quadro(json) => return Ok(Some(json)),
            Retirada::Fechada => return Err(ErroCompanionFfi::Desconectado),
            Retirada::Vazia => {}
        }
        if prazo.is_zero() {
            return if self.conectado() {
                Ok(None)
            } else {
                Err(ErroCompanionFfi::Desconectado)
            };
        }
        match tokio::time::timeout(prazo, self.fila.aguardar_proximo()).await {
            Ok(Some(json)) => Ok(Some(json)),
            Ok(None) => Err(ErroCompanionFfi::Desconectado),
            Err(_) if !self.conectado() => Err(ErroCompanionFfi::Desconectado),
            Err(_) => Ok(None),
        }
    }

    /// A transferência serializa os pedidos P0. Os outros RPCs podem enviar e receber em paralelo.
    pub(crate) async fn pedir_chunk(
        &self,
        id: String,
        json: String,
    ) -> Result<String, ErroCompanionFfi> {
        struct LimparRespostaP0<'a>(&'a RespostaP0);
        impl Drop for LimparRespostaP0<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
            }
        }

        let (tx, rx) = oneshot::channel();
        *self.resposta_p0.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, tx));
        let _limpar = LimparRespostaP0(&self.resposta_p0);
        self.enviar(json).await?;
        let mut vida = self.vida.clone();
        tokio::select! {
            biased;
            quadro = rx => quadro.map_err(|_| ErroCompanionFfi::Desconectado),
            _ = vida.changed() => Err(ErroCompanionFfi::Desconectado),
            _ = tokio::time::sleep(PRAZO_ENVIO) => Err(ErroCompanionFfi::PrazoEsgotado),
        }
    }
}

impl CanalUrgente {
    /// RPC de upload: registra a espera por `request_uuid`, enfileira o quadro e aguarda a
    /// resposta roteada pelo despachante. Não serializa com outros RPCs. A entrada pendente sai
    /// do mapa em qualquer desfecho (resposta, timeout, erro de envio, desconexão ou cancelamento
    /// do futuro).
    pub(crate) async fn pedir_upload(
        &self,
        id: String,
        json: String,
    ) -> Result<String, ErroCompanionFfi> {
        self.pedir_upload_com_prazo(id, json, PRAZO_RESPOSTA_UPLOAD)
            .await
    }

    async fn pedir_upload_com_prazo(
        &self,
        id: String,
        json: String,
        prazo_resposta: Duration,
    ) -> Result<String, ErroCompanionFfi> {
        struct LimparRespostaUpload<'a>(&'a RespostasUpload, String);
        impl Drop for LimparRespostaUpload<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
            }
        }

        if !self.conectado() {
            return Err(ErroCompanionFfi::Desconectado);
        }
        let (tx, rx) = oneshot::channel();
        self.respostas_upload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), tx);
        let _limpar = LimparRespostaUpload(&self.respostas_upload, id);
        // Se a conexão caiu entre a checagem e o registro, o mapa já foi esvaziado: sem este
        // segundo teste a espera só terminaria no prazo.
        if !self.conectado() {
            return Err(ErroCompanionFfi::Desconectado);
        }
        self.enviar(json).await?;
        let mut vida = self.vida.clone();
        tokio::select! {
            biased;
            quadro = rx => quadro.map_err(|_| ErroCompanionFfi::Desconectado),
            _ = vida.changed() => Err(ErroCompanionFfi::Desconectado),
            _ = tokio::time::sleep(prazo_resposta) => Err(ErroCompanionFfi::PrazoEsgotado),
        }
    }
}

fn quadro_valido(json: &str) -> bool {
    serde_json::from_str::<Cabecalho>(json).is_ok_and(|q| !q.tipo.is_empty())
}

async fn distribuir_quadros(
    mut rx: mpsc::Receiver<Vec<u8>>,
    fila: Arc<FilaQuadros>,
    resposta_p0: RespostaP0,
    respostas_upload: RespostasUpload,
    credenciais: Option<Arc<ContextoCredenciaisVivo>>,
) {
    while let Some(bytes) = rx.recv().await {
        let Ok(json) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(cabecalho) = serde_json::from_str::<Cabecalho>(&json) else {
            continue;
        };
        if cabecalho.tipo.is_empty() {
            continue;
        }
        if cabecalho.tipo == "credenciais_sync_resposta" {
            // Push ao vivo (ex.: revogação de terceiro): atualiza estado/K_rede sem expor
            // quadro desconhecido para o Kotlin.
            if let Some(ctx) = &credenciais
                && let Ok(MensagemControleRede::CredenciaisSyncResposta {
                    eventos_log,
                    envelope_k_rede,
                    atestado_renovado,
                    ..
                }) = serde_json::from_str::<MensagemControleRede>(&json)
            {
                let mut est = ctx.estado_local.lock().unwrap_or_else(|e| e.into_inner());
                match est.aplicar_credenciais_sync(
                    &eventos_log,
                    envelope_k_rede.as_ref(),
                    atestado_renovado.as_ref(),
                    None,
                ) {
                    Ok(true) => {
                        if let Ok(novo_json) = est.to_json() {
                            *ctx.estado_atualizado_json
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = Some(novo_json);
                        }
                    }
                    Ok(false) => {}
                    Err(ErroCompanionFfi::DispositivoRevogado) => {
                        if let Ok(novo_json) = est.to_json() {
                            *ctx.estado_atualizado_json
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = Some(novo_json);
                        }
                        return;
                    }
                    Err(_) => {}
                }
            }
            continue;
        }
        if cabecalho.tipo == "conversa_arquivo_chunk_resp" {
            let mut resposta = resposta_p0.lock().unwrap_or_else(|e| e.into_inner());
            if resposta
                .as_ref()
                .is_some_and(|(id, _)| cabecalho.request_uuid.as_deref() == Some(id.as_str()))
                && let Some((_, responder)) = resposta.take()
            {
                let _ = responder.send(json);
                continue;
            }
        }
        if TIPOS_RESPOSTA_UPLOAD.contains(&cabecalho.tipo.as_str()) {
            // Slot próprio: entrega a quem espera esse `request_uuid`; sem dono (timeout,
            // cancelamento ou resposta desconhecida) o quadro é descartado, nunca vai à fila.
            let dono = cabecalho.request_uuid.as_deref().and_then(|id| {
                respostas_upload
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(id)
            });
            if let Some(responder) = dono {
                let _ = responder.send(json);
            }
            continue;
        }
        let entrada = EntradaFila::nova(&cabecalho.tipo, json);
        if !fila.enfileirar(entrada).await {
            return;
        }
    }
}

/// Apoio compartilhado pelos testes do canal e do upload: um `CanalUrgente` real sobre TCP local.
#[cfg(test)]
pub(crate) mod apoio_teste {
    use super::*;
    use atelier_rede_protocolo::rede::transporte::{
        QuadroTransporte, escrever_frame, ler_frame,
    };
    use atelier_rede_protocolo::rede::{
        AtestadoVigencia, CabecaLog, CanalTransporte, PapelDispositivo,
    };
    use tokio::net::{TcpListener, TcpStream};

    pub(crate) async fn abrir_par_tcp() -> (Arc<CanalUrgente>, JoinHandle<()>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (cliente, servidor) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let cliente = cliente.unwrap();
        let (servidor, _) = servidor.unwrap();
        let conexao = ConexaoAutenticada {
            stream: cliente,
            canal: CanalTransporte::Urgente,
            par_pub: [1u8; 32],
            par_atestado: AtestadoVigencia {
                device_pub: [1u8; 32],
                dono_id: "dono-teste".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec![],
                emitido_em: 1,
                expira_em: i64::MAX,
                cabeca_log: CabecaLog {
                    seq: 1,
                    hash: [0u8; 32],
                },
                assinaturas: vec![],
            },
            tls_exporter: [2u8; 32],
            limite_frame: LIMITE_FRAME_PADRAO,
            k_rede_versao_negociada: 1,
            somente_renovacao: false,
            bootstrap_catalogo: false,
        };
        let (canal, tarefa) = CanalUrgente::abrir(conexao);
        (canal, tarefa, servidor)
    }

    pub(crate) async fn enviar_dados_servidor(servidor: &mut TcpStream, bytes: Vec<u8>) {
        let quadro = QuadroTransporte::Dados(bytes).codificar();
        escrever_frame(servidor, &quadro, LIMITE_FRAME_PADRAO)
            .await
            .unwrap();
    }

    pub(crate) async fn enviar_json_servidor(servidor: &mut TcpStream, valor: &Value) {
        enviar_dados_servidor(servidor, valor.to_string().into_bytes()).await;
    }

    /// Lê o próximo quadro de dados que o cliente escreveu, ignorando Ping/Pong do heartbeat.
    pub(crate) async fn ler_json_cliente(servidor: &mut TcpStream) -> Value {
        loop {
            let bruto = tokio::time::timeout(
                Duration::from_secs(5),
                ler_frame(servidor, LIMITE_FRAME_PADRAO),
            )
            .await
            .expect("o cliente deveria ter escrito um quadro")
            .unwrap();
            if let QuadroTransporte::Dados(bytes) = QuadroTransporte::decodificar(&bruto).unwrap() {
                return serde_json::from_slice(&bytes).unwrap();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::apoio_teste::*;
    use super::*;

    async fn drenar_disponiveis(canal: &CanalUrgente) -> Vec<Value> {
        let mut saida = Vec::new();
        while let Some(texto) = canal.receber(Duration::from_millis(150)).await.unwrap() {
            saida.push(serde_json::from_str(&texto).unwrap());
        }
        saida
    }

    #[tokio::test]
    async fn rajada_streaming_preserva_sessao_entrega_rpc_e_emite_atrasou() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;

        // 600 quadros de streaming delta sem consumidor drenando durante a rajada.
        for i in 0..600 {
            let quadro = json!({
                "tipo": "conversa_streaming",
                "bancada_id": "ws-1",
                "conversa_uuid": "conv-1",
                "mandatario_geracao": 7,
                "op": "delta",
                "evento": { "seq": i, "texto": "chunk" }
            });
            enviar_json_servidor(&mut servidor, &quadro).await;
        }
        let resp = json!({
            "tipo": "conversa_cmd_resp",
            "request_uuid": "req-critica-1",
            "ok": true
        });
        enviar_json_servidor(&mut servidor, &resp).await;

        // Dá tempo ao distribuidor para processar toda a rajada antes de ler.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(canal.conectado(), "sessão deve permanecer viva após rajada");

        let recebidos = drenar_disponiveis(&canal).await;
        assert!(canal.conectado(), "sessão deve seguir conectada após drenar");

        // Deve conter a resposta RPC intacta.
        assert!(
            recebidos.iter().any(|q| {
                q["tipo"] == "conversa_cmd_resp"
                    && q["request_uuid"] == "req-critica-1"
                    && q["ok"] == true
            }),
            "conversa_cmd_resp deveria chegar intacta"
        );

        // Deve conter exatamente um quadro sintético `atrasou` para a conversa.
        let atrasos: Vec<&Value> = recebidos
            .iter()
            .filter(|q| q["tipo"] == "conversa_streaming" && q["op"] == "atrasou")
            .collect();
        assert_eq!(atrasos.len(), 1, "atrasou não deve duplicar na fila");
        assert_eq!(atrasos[0]["bancada_id"], "ws-1");
        assert_eq!(atrasos[0]["conversa_uuid"], "conv-1");
        assert_eq!(atrasos[0]["mandatario_geracao"], 7);
        assert_eq!(atrasos[0]["evento"], json!({}));

        tarefa.abort();
    }

    #[tokio::test]
    async fn rajada_formato_nativo_desktop_e_terminal_nao_descartam_criticos() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;

        // 300 quadros no formato nativo do desktop (op dentro de `evento`) + 300 de terminal.
        for i in 0..300 {
            let quadro = json!({
                "tipo": "conversa_streaming",
                "bancada_id": "ws-desktop",
                "conversa_uuid": "conv-desktop",
                "mandatario_geracao": 3,
                "evento": { "op": if i == 0 { "tudo" } else { "ev" }, "seq": i }
            });
            enviar_json_servidor(&mut servidor, &quadro).await;
        }
        for i in 0..300 {
            let quadro = json!({
                "tipo": "companion_terminal_saida",
                "terminal_id": "term-1",
                "dados": format!("linha {i}\n")
            });
            enviar_json_servidor(&mut servidor, &quadro).await;
        }
        for tipo in ["companion_estado_rede", "sinal_atencao", "erro_controle"] {
            enviar_json_servidor(&mut servidor, &json!({ "tipo": tipo, "marca": tipo })).await;
        }

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(canal.conectado());

        let recebidos = drenar_disponiveis(&canal).await;
        for tipo in ["companion_estado_rede", "sinal_atencao", "erro_controle"] {
            assert!(
                recebidos.iter().any(|q| q["tipo"] == tipo),
                "quadro crítico {tipo} nunca pode ser descartado"
            );
        }
        let atrasos = recebidos
            .iter()
            .filter(|q| q["tipo"] == "conversa_streaming" && q["op"] == "atrasou")
            .count();
        assert_eq!(atrasos, 1);

        tarefa.abort();
    }

    #[tokio::test]
    async fn ignora_utf8_e_json_invalidos_sem_matar_sessao() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;

        // Bytes UTF-8 inválidos.
        enviar_dados_servidor(&mut servidor, vec![0xff, 0xfe, 0x80]).await;
        // JSON malformado.
        enviar_dados_servidor(&mut servidor, b"{json quebrado".to_vec()).await;
        // JSON sem campo `tipo`.
        enviar_dados_servidor(&mut servidor, b"{\"ok\":true}".to_vec()).await;
        // JSON com `tipo` vazio.
        enviar_dados_servidor(&mut servidor, b"{\"tipo\":\"\"}".to_vec()).await;
        // Quadro válido logo depois.
        let valido = json!({
            "tipo": "companion_estado_rede",
            "online": true
        });
        enviar_json_servidor(&mut servidor, &valido).await;

        let recebido = canal
            .receber(Duration::from_secs(2))
            .await
            .expect("sessão não deve cair por quadros inválidos")
            .expect("quadro válido deveria ser entregue");
        let recebido: Value = serde_json::from_str(&recebido).unwrap();
        assert_eq!(recebido, valido);
        assert!(canal.conectado());

        tarefa.abort();
    }

    #[tokio::test]
    async fn encerramento_tcp_drena_restante_e_marca_desconectado() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;

        let q1 = json!({ "tipo": "sinal_atencao", "seq": 1 });
        let q2 = json!({ "tipo": "sinal_atencao", "seq": 2 });
        enviar_json_servidor(&mut servidor, &q1).await;
        enviar_json_servidor(&mut servidor, &q2).await;

        // Fecha a conexão TCP real do lado do servidor.
        drop(servidor);

        // Aguarda a tarefa encerrar e fechar a fila.
        tokio::time::timeout(Duration::from_secs(2), tarefa)
            .await
            .expect("tarefa deveria encerrar após fechamento TCP")
            .unwrap();

        assert!(
            !canal.conectado(),
            "conectado() deve virar false após fechamento TCP"
        );

        // Drena os quadros que já haviam sido entregues antes do EOF.
        let mut drenados = Vec::new();
        loop {
            match canal.receber(Duration::from_millis(200)).await {
                Ok(Some(json)) => drenados.push(serde_json::from_str::<Value>(&json).unwrap()),
                Ok(None) => panic!("não deveria dar timeout com canal fechado"),
                Err(ErroCompanionFfi::Desconectado) => break,
                Err(outro) => panic!("erro inesperado: {outro:?}"),
            }
        }
        assert_eq!(drenados, vec![q1, q2]);
    }

    #[tokio::test]
    async fn fila_cheia_de_criticos_descarta_delta_entrante_e_aguarda_vaga_para_critico() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;

        // Enche todos os 512 slots com quadros críticos.
        for i in 0..CAPACIDADE_FILA_QUADROS {
            enviar_json_servidor(
                &mut servidor,
                &json!({ "tipo": "conversa_cmd_resp", "request_uuid": format!("r-{i}"), "ok": true }),
            )
            .await;
        }
        // Um delta chegando com a fila 100% crítica é descartado sem matar a sessão e gera atrasou.
        enviar_json_servidor(
            &mut servidor,
            &json!({
                "tipo": "conversa_streaming",
                "bancada_id": "ws-crit",
                "conversa_uuid": "conv-crit",
                "mandatario_geracao": 2,
                "op": "delta",
                "evento": {}
            }),
        )
        .await;
        // Um 513º crítico chega: deve aguardar vaga até o consumidor liberar (dentro de 2s).
        enviar_json_servidor(
            &mut servidor,
            &json!({ "tipo": "conversa_cmd_resp", "request_uuid": "r-extra", "ok": true }),
        )
        .await;

        // Aguarda um pouco para o distribuidor bater na espera da 513ª crítica, depois começa a drenar.
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(canal.conectado());

        let recebidos = drenar_disponiveis(&canal).await;
        assert!(canal.conectado());
        assert!(
            recebidos
                .iter()
                .any(|q| q["tipo"] == "conversa_cmd_resp" && q["request_uuid"] == "r-extra"),
            "513º quadro crítico deveria entrar assim que consumidor abriu vaga"
        );
        let atrasos: Vec<&Value> = recebidos
            .iter()
            .filter(|q| q["tipo"] == "conversa_streaming" && q["op"] == "atrasou")
            .collect();
        assert_eq!(atrasos.len(), 1);
        assert_eq!(atrasos[0]["bancada_id"], "ws-crit");
        assert_eq!(atrasos[0]["conversa_uuid"], "conv-crit");

        tarefa.abort();
    }

    fn pendentes(canal: &CanalUrgente) -> usize {
        canal.respostas_upload.lock().unwrap().len()
    }

    fn resp_upload(tipo: &str, id: &str) -> Value {
        json!({ "tipo": tipo, "request_uuid": id, "ok": true })
    }

    async fn esperar_pendentes(canal: &CanalUrgente, n: usize) {
        for _ in 0..200 {
            if pendentes(canal) == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("esperava {n} respostas de upload pendentes, há {}", pendentes(canal));
    }

    fn pedido_upload(tipo: &str, id: &str) -> String {
        json!({ "tipo": tipo, "request_uuid": id }).to_string()
    }

    #[tokio::test]
    async fn upload_roteia_respostas_por_request_uuid_fora_de_ordem_sem_poluir_a_fila() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;
        let c1 = Arc::clone(&canal);
        let c2 = Arc::clone(&canal);
        let a = tokio::spawn(async move {
            c1.pedir_upload("req-a".into(), pedido_upload("conversa_upload_chunk", "req-a")).await
        });
        let b = tokio::spawn(async move {
            c2.pedir_upload("req-b".into(), pedido_upload("conversa_upload_finalizar", "req-b")).await
        });
        esperar_pendentes(&canal, 2).await;
        // O cliente realmente escreveu os dois pedidos.
        let mut vistos = vec![
            ler_json_cliente(&mut servidor).await["request_uuid"].as_str().unwrap().to_owned(),
            ler_json_cliente(&mut servidor).await["request_uuid"].as_str().unwrap().to_owned(),
        ];
        vistos.sort();
        assert_eq!(vistos, ["req-a", "req-b"]);
        // Respostas na ordem inversa.
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_upload_finalizar_resp", "req-b")).await;
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_upload_chunk_resp", "req-a")).await;
        let ra: Value = serde_json::from_str(&a.await.unwrap().unwrap()).unwrap();
        let rb: Value = serde_json::from_str(&b.await.unwrap().unwrap()).unwrap();
        assert_eq!((ra["tipo"].as_str(), ra["request_uuid"].as_str()), (Some("conversa_upload_chunk_resp"), Some("req-a")));
        assert_eq!((rb["tipo"].as_str(), rb["request_uuid"].as_str()), (Some("conversa_upload_finalizar_resp"), Some("req-b")));
        assert_eq!(pendentes(&canal), 0);
        // Um quadro comum enviado depois ainda chega pela fila; as respostas de upload, não.
        enviar_json_servidor(&mut servidor, &json!({ "tipo": "sinal_atencao", "marca": 1 })).await;
        let fila = drenar_disponiveis(&canal).await;
        assert_eq!(fila, vec![json!({ "tipo": "sinal_atencao", "marca": 1 })]);
        tarefa.abort();
    }

    #[tokio::test]
    async fn upload_roteia_os_quatro_tipos_de_resposta() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;
        for tipo in TIPOS_RESPOSTA_UPLOAD {
            let id = format!("req-{tipo}");
            let c = Arc::clone(&canal);
            let id2 = id.clone();
            let espera = tokio::spawn(async move {
                c.pedir_upload(id2.clone(), pedido_upload("conversa_upload_iniciar", &id2)).await
            });
            esperar_pendentes(&canal, 1).await;
            enviar_json_servidor(&mut servidor, &resp_upload(tipo, &id)).await;
            let resp: Value = serde_json::from_str(&espera.await.unwrap().unwrap()).unwrap();
            assert_eq!(resp["tipo"], tipo);
        }
        assert!(drenar_disponiveis(&canal).await.is_empty());
        tarefa.abort();
    }

    #[tokio::test]
    async fn upload_timeout_limpa_pendente_e_resposta_tardia_e_descartada() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;
        let r = canal
            .pedir_upload_com_prazo(
                "req-lento".into(),
                pedido_upload("conversa_upload_chunk", "req-lento"),
                Duration::from_millis(80),
            )
            .await;
        assert_eq!(r, Err(ErroCompanionFfi::PrazoEsgotado));
        assert_eq!(pendentes(&canal), 0, "o timeout limpa a entrada pendente");
        // A resposta chega tarde: não vai para a fila genérica e não derruba a sessão.
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_upload_chunk_resp", "req-lento")).await;
        // Resposta de upload sem nenhum pedido (request_uuid desconhecido) também é descartada.
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_upload_cancelar_resp", "desconhecido")).await;
        enviar_json_servidor(&mut servidor, &json!({ "tipo": "conversa_upload_iniciar_resp", "ok": true })).await;
        assert!(drenar_disponiveis(&canal).await.is_empty());
        assert!(canal.conectado());
        // O canal continua útil para o próximo RPC.
        let c = Arc::clone(&canal);
        let prox = tokio::spawn(async move {
            c.pedir_upload("req-novo".into(), pedido_upload("conversa_upload_chunk", "req-novo")).await
        });
        esperar_pendentes(&canal, 1).await;
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_upload_chunk_resp", "req-novo")).await;
        assert!(prox.await.unwrap().is_ok());
        tarefa.abort();
    }

    #[tokio::test]
    async fn upload_cancelamento_do_futuro_limpa_pendente() {
        let (canal, tarefa, _servidor) = abrir_par_tcp().await;
        let c = Arc::clone(&canal);
        let espera = tokio::spawn(async move {
            c.pedir_upload("req-x".into(), pedido_upload("conversa_upload_chunk", "req-x")).await
        });
        esperar_pendentes(&canal, 1).await;
        espera.abort();
        let _ = espera.await;
        esperar_pendentes(&canal, 0).await;
        tarefa.abort();
    }

    #[tokio::test]
    async fn upload_erro_de_envio_limpa_pendente() {
        let (canal, tarefa, _servidor) = abrir_par_tcp().await;
        // Sem `tipo`: `enviar` recusa antes de escrever.
        let r = canal.pedir_upload("req-ruim".into(), "{\"request_uuid\":\"req-ruim\"}".into()).await;
        assert_eq!(r, Err(ErroCompanionFfi::QuadroInvalido));
        assert_eq!(pendentes(&canal), 0);
        // Maior que o limite do frame.
        let grande = json!({ "tipo": "conversa_upload_chunk", "request_uuid": "r", "x": "a".repeat(LIMITE_FRAME_PADRAO) });
        let r = canal.pedir_upload("r".into(), grande.to_string()).await;
        assert_eq!(r, Err(ErroCompanionFfi::QuadroInvalido));
        assert_eq!(pendentes(&canal), 0);
        tarefa.abort();
    }

    #[tokio::test]
    async fn upload_desconexao_acorda_todos_os_pendentes_na_hora() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        let mut esperas = Vec::new();
        for i in 0..3 {
            let c = Arc::clone(&canal);
            esperas.push(tokio::spawn(async move {
                let id = format!("req-{i}");
                c.pedir_upload(id.clone(), pedido_upload("conversa_upload_chunk", &id)).await
            }));
        }
        esperar_pendentes(&canal, 3).await;
        let inicio = tokio::time::Instant::now();
        drop(servidor);
        for espera in esperas {
            assert_eq!(espera.await.unwrap(), Err(ErroCompanionFfi::Desconectado));
        }
        assert!(
            inicio.elapsed() < Duration::from_secs(3),
            "a desconexão não pode esperar o prazo de resposta"
        );
        esperar_pendentes(&canal, 0).await;
        let _ = tarefa.await;
    }

    #[tokio::test]
    async fn upload_em_canal_ja_desconectado_falha_sem_deixar_pendente() {
        let (canal, tarefa, servidor) = abrir_par_tcp().await;
        drop(servidor);
        let _ = tarefa.await;
        let r = canal
            .pedir_upload("req-y".into(), pedido_upload("conversa_upload_chunk", "req-y"))
            .await;
        assert_eq!(r, Err(ErroCompanionFfi::Desconectado));
        assert_eq!(pendentes(&canal), 0);
    }

    #[tokio::test]
    async fn upload_nao_interfere_com_o_slot_p0_nem_com_a_fila() {
        let (canal, tarefa, mut servidor) = abrir_par_tcp().await;
        let c = Arc::clone(&canal);
        let p0 = tokio::spawn(async move {
            c.pedir_chunk("req-p0".into(), pedido_upload("conversa_arquivo_chunk_pedido", "req-p0")).await
        });
        let c = Arc::clone(&canal);
        let up = tokio::spawn(async move {
            c.pedir_upload("req-up".into(), pedido_upload("conversa_upload_chunk", "req-up")).await
        });
        esperar_pendentes(&canal, 1).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_upload_chunk_resp", "req-up")).await;
        enviar_json_servidor(&mut servidor, &resp_upload("conversa_arquivo_chunk_resp", "req-p0")).await;
        assert!(up.await.unwrap().is_ok());
        assert!(p0.await.unwrap().is_ok());
        assert!(drenar_disponiveis(&canal).await.is_empty());
        tarefa.abort();
    }

    #[tokio::test]
    async fn push_credenciais_sync_auto_revogacao_persiste_estado_antes_de_encerrar() {
        use atelier_rede_protocolo::rede::log_dispositivos::{
            EventoLogDispositivos, PayloadDelegar, PayloadRevogar,
        };
        use atelier_rede_protocolo::rede::tipos::{
            AtestadoVigencia, CabecaLog, CanalTransporte, EstadoWorker, PapelDispositivo,
        };
        use atelier_rede_protocolo::rede::vigencia::criar_atestado_inicial;
        use ed25519_dalek::SigningKey;
        use std::collections::BTreeMap;

        let sk_raiz = SigningKey::from_bytes(&[0x11; 32]);
        let sk_pc = SigningKey::from_bytes(&[0x31; 32]);
        let sk_comp = SigningKey::from_bytes(&[0x42; 32]);
        let pc_pub = sk_pc.verifying_key().to_bytes();
        let comp_pub = sk_comp.verifying_key().to_bytes();
        let dono_id = "dono-teste".to_string();

        let e1 = EventoLogDispositivos::criar_delegar(
            1,
            [0u8; 32],
            pc_pub,
            &PayloadDelegar {
                device_id: "pc-1".into(),
                nome: "PC".into(),
                os: "linux".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec!["admin".into()],
                x25519_pub: [0x32; 32],
                chaves_versao: BTreeMap::new(),
                envelopes_hashes: vec![],
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::default(),
            },
            "2026-12-30T10:00:00Z",
            &sk_raiz,
        )
        .unwrap();
        let e2 = EventoLogDispositivos::criar_delegar(
            2,
            e1.hash,
            comp_pub,
            &PayloadDelegar {
                device_id: "comp-1".into(),
                nome: "Celular".into(),
                os: "android".into(),
                papel: PapelDispositivo::Companion,
                capacidades: vec!["assinar".into()],
                x25519_pub: [0x43; 32],
                chaves_versao: BTreeMap::new(),
                envelopes_hashes: vec![],
                agentes_disponiveis: vec![],
                aceita_worker: false,
                max_slots: 0,
                estado_worker: EstadoWorker::default(),
            },
            "2026-12-30T10:01:00Z",
            &sk_pc,
        )
        .unwrap();
        let e3_rev = EventoLogDispositivos::criar_revogar(
            3,
            e2.hash,
            comp_pub,
            &PayloadRevogar {
                motivo: Some("perdido".into()),
                envelopes_hashes: vec![[0x77; 32]],
                ..Default::default()
            },
            "2026-12-30T10:02:00Z",
            &sk_pc,
        )
        .unwrap();

        let agora = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let at_comp = criar_atestado_inicial(
            dono_id.clone(),
            PapelDispositivo::Companion,
            vec!["assinar".into()],
            CabecaLog {
                seq: e2.seq,
                hash: e2.hash,
            },
            agora - 10,
            &sk_comp,
            &sk_pc,
        )
        .unwrap();

        let x25519_bytes: Vec<u8> = vec![0x43u8; 32];
        let k_rede_bytes: Vec<u8> = vec![0x55u8; 32];
        let estado_json = json!({
            "v": 1,
            "ed25519": sk_comp.to_bytes().to_vec(),
            "x25519": x25519_bytes,
            "atestado": at_comp,
            "k_rede": [1, k_rede_bytes],
            "identidade_rede": {
                "dono_id": dono_id,
                "raiz_pub": sk_raiz.verifying_key().to_bytes().to_vec(),
            },
            "mandatario_pub": pc_pub.to_vec(),
            "log_eventos": [e1, e2],
            "enderecos": ["127.0.0.1:7478"],
        })
        .to_string();
        let estado_local = EstadoLocal::de_json(&estado_json).unwrap();
        let slot_atualizado = Arc::new(std::sync::Mutex::new(None::<String>));
        let ctx = Arc::new(ContextoCredenciaisVivo {
            estado_local: std::sync::Mutex::new(estado_local),
            estado_atualizado_json: Arc::clone(&slot_atualizado),
        });

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (cliente, servidor) = tokio::join!(tokio::net::TcpStream::connect(addr), listener.accept());
        let cliente = cliente.unwrap();
        let (mut servidor, _) = servidor.unwrap();
        let conexao = ConexaoAutenticada {
            stream: cliente,
            canal: CanalTransporte::Urgente,
            par_pub: pc_pub,
            par_atestado: AtestadoVigencia {
                device_pub: pc_pub,
                dono_id: "dono-teste".into(),
                papel: PapelDispositivo::Par,
                capacidades: vec![],
                emitido_em: 1,
                expira_em: i64::MAX,
                cabeca_log: CabecaLog {
                    seq: 2,
                    hash: [0u8; 32],
                },
                assinaturas: vec![],
            },
            tls_exporter: [2u8; 32],
            limite_frame: LIMITE_FRAME_PADRAO,
            k_rede_versao_negociada: 1,
            somente_renovacao: false,
            bootstrap_catalogo: false,
        };
        let (_canal, tarefa) = CanalUrgente::abrir_com_credenciais(conexao, Some(ctx), Vec::new());

        let push = MensagemControleRede::CredenciaisSyncResposta {
            eventos_log: vec![e3_rev],
            envelope_k_rede: None,
            atestado_renovado: None,
            atestados_pares: Vec::new(),
        };
        enviar_dados_servidor(&mut servidor, serde_json::to_vec(&push).unwrap()).await;

        let prazo = tokio::time::Instant::now() + Duration::from_secs(3);
        let salvo = loop {
            if let Some(s) = slot_atualizado.lock().unwrap().clone() {
                break s;
            }
            assert!(
                tokio::time::Instant::now() < prazo,
                "estado_atualizado_json não foi persistido antes de encerrar o canal"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        };
        let est_pos = EstadoLocal::de_json(&salvo).unwrap();
        assert_eq!(
            est_pos.validar_para_conexao(None).err(),
            Some(ErroCompanionFfi::DispositivoRevogado),
            "estado salvo deve conter a prova da própria revogação"
        );
        drop(servidor);
        tarefa.abort();
    }
}
