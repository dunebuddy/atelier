package br.com.atelier.companion.model

data class TerminalResumo(
    val terminalId: String,
    val mesaChave: String,
    val titulo: String,
    val cwdRelativo: String,
    val ativo: Boolean = true,
)
