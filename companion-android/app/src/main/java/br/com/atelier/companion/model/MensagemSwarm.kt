package br.com.atelier.companion.model

data class MensagemSwarm(
    val canal: String,
    val autor: String,
    val papel: String,
    val endereco: String,
    val texto: String,
    val ajuda: Boolean = false,
)
