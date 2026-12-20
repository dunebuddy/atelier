package br.com.atelier.companion.model

data class ArquivoAlterado(
    val caminho: String,
    val adicoes: Int,
    val remocoes: Int,
    val horario: String,
)
