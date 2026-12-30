package br.com.atelier.companion.platform.network

interface TransporteCompanion {
    suspend fun iniciarUploadAnexo(
        bancadaId: String,
        conversaUuid: String,
        geracaoEsperada: Long,
        nome: String,
        mime: String?,
        tamanhoBytes: Long,
        sha256: String,
    ): UploadIniciadoTransporte = throw UnsupportedOperationException("Transporte sem upload de anexos.")

    suspend fun enviarChunkUploadAnexo(
        uploadId: String,
        indice: Long,
        dados: ByteArray,
    ): UploadChunkAckTransporte = throw UnsupportedOperationException("Transporte sem upload de anexos.")

    suspend fun finalizarUploadAnexo(
        uploadId: String,
        geracaoEsperada: Long,
    ): UploadFinalizadoTransporte = throw UnsupportedOperationException("Transporte sem upload de anexos.")

    suspend fun cancelarUploadAnexo(uploadId: String) {
        throw UnsupportedOperationException("Transporte sem upload de anexos.")
    }
}
