package br.com.atelier.companion.model

data class AnexoMensagem(
    val nome: String,
    val tipo: String,
    val tamanhoBytes: Long?,
    val caminho: String? = null,
    val mime: String? = null,
) {
    val ehImagem: Boolean
        get() = tipo == "imagem" || tipo == "image" || mime?.startsWith("image/", ignoreCase = true) == true
}
