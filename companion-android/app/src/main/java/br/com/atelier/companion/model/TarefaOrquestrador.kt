package br.com.atelier.companion.model

data class TarefaOrquestrador(
    val titulo: String,
    val responsavel: String,
    val esperaExterna: Boolean = false,
    val concluida: Boolean = false,
)
