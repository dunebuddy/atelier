package br.com.atelier.companion.model

data class AnexoMensagem(val nome: String, val tipo: String, val tamanhoBytes: Long?) {
    val ehImagem: Boolean get() = tipo == "imagem" || tipo == "image"
}
