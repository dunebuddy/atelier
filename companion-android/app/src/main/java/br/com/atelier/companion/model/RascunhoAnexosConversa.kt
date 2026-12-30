package br.com.atelier.companion.model

data class RascunhoAnexosConversa(
    val anexos: List<AnexoRascunho> = emptyList(),
    val preparando: Boolean = false,
    val enviando: Boolean = false,
    val erro: String? = null,
    val legendaCancelada: String? = null,
)
