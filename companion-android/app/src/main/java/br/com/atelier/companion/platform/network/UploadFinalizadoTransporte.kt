package br.com.atelier.companion.platform.network

data class UploadFinalizadoTransporte(
    val uploadId: String,
    val nome: String,
    val anexoTipo: String,
    val mime: String?,
    val tamanhoBytes: Long,
    val sha256: String,
    val expiraEm: Long,
)
