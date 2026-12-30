package br.com.atelier.companion.platform.network

data class UploadIniciadoTransporte(
    val uploadId: String,
    val tamanhoChunk: Long,
    val totalChunks: Long,
    val proximoIndice: Long,
    val expiraEm: Long,
)
