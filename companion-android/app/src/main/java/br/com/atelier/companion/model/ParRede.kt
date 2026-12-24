package br.com.atelier.companion.model

/**
 * Computador `Par` da Rede Pessoal visto por este celular (Multi-PC). [escopos] são os Workspaces
 * deste celular que o computador tem; [atual] marca o computador a que o celular está conectado.
 */
data class ParRede(
    val deviceId: String,
    val nome: String,
    val enderecos: List<String>,
    val online: Boolean,
    val escopos: List<String>,
    val atual: Boolean = false,
    val escoposDetalhe: List<EscopoDetalhe> = emptyList(),
)
