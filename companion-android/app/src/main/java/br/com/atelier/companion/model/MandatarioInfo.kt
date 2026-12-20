package br.com.atelier.companion.model

data class MandatarioInfo(
    val deviceId: String,
    val nome: String,
    val rota: String,
    val ultimoContato: Long,
    val vigenciaAte: Long,
)
