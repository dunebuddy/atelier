package br.com.atelier.companion.model

data class CapacidadesConversa(
    val assinar: Boolean = true,
    val responder: Boolean = true,
    val parar: Boolean = true,
    val enviar: Boolean = false,
    val permissao: Boolean = false,
)
