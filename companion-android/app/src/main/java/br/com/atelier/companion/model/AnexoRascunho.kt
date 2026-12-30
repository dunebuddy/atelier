package br.com.atelier.companion.model

import java.io.File

data class AnexoRascunho(
    val idLocal: String,
    val nome: String,
    val mime: String?,
    val tamanhoBytes: Long,
    val sha256: String,
    val ehImagem: Boolean,
    val arquivoLocal: File,
    val miniaturaPath: File? = null,
) {
    val resumo: AnexoMensagem
        get() = AnexoMensagem(nome, if (ehImagem) "imagem" else "arquivo", tamanhoBytes)

    internal fun limparArquivos() {
        arquivoLocal.delete()
        miniaturaPath?.delete()
    }
}
