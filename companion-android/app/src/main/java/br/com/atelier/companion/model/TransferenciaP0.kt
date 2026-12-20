package br.com.atelier.companion.model

data class TransferenciaP0(
    val caminho: String,
    val progresso: Float,
    val cancelada: Boolean = false,
)
