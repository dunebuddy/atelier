package br.com.atelier.companion.platform.network

data class UploadChunkAckTransporte(
    val uploadId: String,
    val indice: Long,
    val proximoIndice: Long,
    val totalChunks: Long,
)
