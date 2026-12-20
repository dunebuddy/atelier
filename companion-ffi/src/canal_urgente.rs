use std::sync::{Arc, Mutex as MutexSync};
use std::time::Duration;

use atelier_rede_protocolo::rede::transporte::{
    ConexaoAutenticada, ConfigHeartbeat, LIMITE_FRAME_PADRAO, executar_loop_heartbeat,
};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::ErroCompanionFfi;

const CAPACIDADE_FILA: usize = 16;
const PRAZO_ENVIO: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct Cabecalho {
    tipo: String,
    #[serde(default)]
    request_uuid: Option<String>,
}

type RespostaP0 = Arc<MutexSync<Option<(String, oneshot::Sender<String>)>>>;

pub(crate) struct CanalUrgente {
    tx: mpsc::Sender<Vec<u8>>,
    rx: Mutex<mpsc::Receiver<String>>,
    vida: watch::Receiver<()>,
    resposta_p0: RespostaP0,
    pub transferencia: Mutex<()>,
}

impl CanalUrgente {
    pub(crate) fn abrir<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        conexao: ConexaoAutenticada<S>,
    ) -> (Arc<Self>, JoinHandle<()>) {
        let (tx, tx_rede) = mpsc::channel(CAPACIDADE_FILA);
        let (rx_rede, rx) = mpsc::channel(CAPACIDADE_FILA);
        let (tx_quadros, rx_quadros) = mpsc::channel(CAPACIDADE_FILA);
        let (vida_tx, vida) = watch::channel(());
        let resposta_p0 = RespostaP0::default();
        let canal = Arc::new(Self {
            tx,
            rx: Mutex::new(rx_quadros),
            vida,
            resposta_p0: Arc::clone(&resposta_p0),
            transferencia: Mutex::new(()),
        });
        let limite = conexao.limite_frame;
        let tarefa = tokio::spawn(async move {
            let _vida = vida_tx;
            tokio::select! {
                biased;
                _ = distribuir_quadros(rx, tx_quadros, resposta_p0) => {}
                _ = executar_loop_heartbeat(conexao.into_inner(), limite, ConfigHeartbeat::default(), tx_rede, rx_rede) => {}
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
        tokio::time::timeout(PRAZO_ENVIO, self.tx.send(json.into_bytes()))
            .await
            .map_err(|_| ErroCompanionFfi::PrazoEsgotado)?
            .map_err(|_| ErroCompanionFfi::Desconectado)
    }

    pub(crate) async fn receber(
        &self,
        prazo: Duration,
    ) -> Result<Option<String>, ErroCompanionFfi> {
        match tokio::time::timeout(prazo, async { self.rx.lock().await.recv().await }).await {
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
        let (tx, rx) = oneshot::channel();
        *self.resposta_p0.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, tx));
        let resultado = async {
            self.enviar(json).await?;
            let mut vida = self.vida.clone();
            tokio::select! {
                biased;
                quadro = rx => quadro.map_err(|_| ErroCompanionFfi::Desconectado),
                _ = vida.changed() => Err(ErroCompanionFfi::Desconectado),
                _ = tokio::time::sleep(PRAZO_ENVIO) => Err(ErroCompanionFfi::PrazoEsgotado),
            }
        }
        .await;
        self.resposta_p0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        resultado
    }
}

fn quadro_valido(json: &str) -> bool {
    serde_json::from_str::<Cabecalho>(json).is_ok_and(|q| !q.tipo.is_empty())
}

async fn distribuir_quadros(
    mut rx: mpsc::Receiver<Vec<u8>>,
    tx: mpsc::Sender<String>,
    resposta_p0: RespostaP0,
) {
    while let Some(bytes) = rx.recv().await {
        let Ok(json) = String::from_utf8(bytes) else {
            return;
        };
        let Ok(cabecalho) = serde_json::from_str::<Cabecalho>(&json) else {
            return;
        };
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
        // Fila saturada encerra a sessão para preservar ordem e evitar perda silenciosa de RPCs.
        if tx.try_send(json).is_err() {
            return;
        }
    }
}
