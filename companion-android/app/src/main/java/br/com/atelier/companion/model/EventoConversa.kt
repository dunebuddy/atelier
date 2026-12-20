package br.com.atelier.companion.model

data class EventoConversa(
    val evento: Long,
    val conversa: String,
    val texto: String,
    val dePaulo: Boolean = false,
    val acoes: List<String> = emptyList(),
    val arquivo: String? = null,
)
