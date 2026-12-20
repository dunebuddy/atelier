package br.com.atelier.companion.model

data class PlanoItem(
    val titulo: String,
    val concluido: Boolean = false,
    val atual: Boolean = false,
)
