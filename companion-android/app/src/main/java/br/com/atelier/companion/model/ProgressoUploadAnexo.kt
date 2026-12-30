package br.com.atelier.companion.model

data class ProgressoUploadAnexo(
    val conversa: String,
    val nome: String,
    val bytesConfirmados: Long,
    val totalBytes: Long,
    val cancelavel: Boolean = true,
) {
    val fracao: Float
        get() = if (totalBytes == 0L) 0f else bytesConfirmados.toFloat() / totalBytes
}

/** O usuário interrompeu o lote antes de o comando da mensagem ser enviado. */
class EnvioAnexosCancelado : kotlinx.coroutines.CancellationException("Envio de anexos cancelado.")
