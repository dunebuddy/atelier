package br.com.atelier.companion.model

data class CartaoPergunta(
    val evento: Long,
    val conversa: String,
    val titulo: String,
    val opcoes: List<String>,
    val textoLivre: Boolean,
    val resposta: String? = null,
    val detalhe: String? = null,
)
