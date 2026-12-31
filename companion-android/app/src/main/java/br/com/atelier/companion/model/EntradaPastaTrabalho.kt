package br.com.atelier.companion.model

import java.io.File

const val ORIGEM_PASTA_TRABALHO = "pasta_trabalho"
const val ORIGEM_ANEXOS_CONVERSA = "anexos_conversa"
const val ORIGEM_CITADO_NA_CONVERSA = "citado_na_conversa"
const val ORIGEM_CITADO_NO_DOCUMENTO = "citado_no_documento"
const val ORIGEM_ABA_BANCADA = "aba_bancada"
const val LIMITE_INLINE_MIDIA_BYTES = 2_097_152L

/** Identifica qual arquivo abrir no visualizador e por qual origem RPC. */
data class PedidoArquivo(
    val caminho: String,
    val origem: String = ORIGEM_PASTA_TRABALHO,
    val caminhoCitado: String? = null,
    val abaId: String? = null,
    val documentoCodigo: String? = null,
    val titulo: String? = null,
) {
    val nomeExibicao: String
        get() =
            titulo?.takeIf { it.isNotBlank() }
                ?: caminho.substringBefore('#').substringBefore('?').substringAfterLast('/')
                    .ifBlank { caminho }
}

data class EntradaPastaTrabalho(
    val caminho: String,
    val pasta: Boolean = false,
    val tamanho: String = "",
    val conteudo: String = "",
    val imagem: List<Byte>? = null,
    val mime: String? = null,
    val tamanhoBytes: Long? = null,
    val arquivoLocalCache: File? = null,
    val dadosBytes: ByteArray? = null,
    val transferenciaId: String? = null,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is EntradaPastaTrabalho) return false
        return caminho == other.caminho &&
            pasta == other.pasta &&
            tamanho == other.tamanho &&
            conteudo == other.conteudo &&
            imagem == other.imagem &&
            mime == other.mime &&
            tamanhoBytes == other.tamanhoBytes &&
            arquivoLocalCache == other.arquivoLocalCache &&
            (dadosBytes == null && other.dadosBytes == null ||
                (dadosBytes != null && other.dadosBytes != null && dadosBytes.contentEquals(other.dadosBytes))) &&
            transferenciaId == other.transferenciaId
    }

    override fun hashCode(): Int {
        var r = caminho.hashCode()
        r = 31 * r + pasta.hashCode()
        r = 31 * r + tamanho.hashCode()
        r = 31 * r + conteudo.hashCode()
        r = 31 * r + (imagem?.hashCode() ?: 0)
        r = 31 * r + (mime?.hashCode() ?: 0)
        r = 31 * r + (tamanhoBytes?.hashCode() ?: 0)
        r = 31 * r + (arquivoLocalCache?.hashCode() ?: 0)
        r = 31 * r + (dadosBytes?.contentHashCode() ?: 0)
        r = 31 * r + (transferenciaId?.hashCode() ?: 0)
        return r
    }
}
