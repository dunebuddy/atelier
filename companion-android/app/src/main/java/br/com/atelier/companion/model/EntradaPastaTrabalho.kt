package br.com.atelier.companion.model

data class EntradaPastaTrabalho(
    val caminho: String,
    val pasta: Boolean = false,
    val tamanho: String = "",
    val conteudo: String = "",
    val imagem: List<Byte>? = null,
)
