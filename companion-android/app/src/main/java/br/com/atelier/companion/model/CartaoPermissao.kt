package br.com.atelier.companion.model

data class CartaoPermissao(
    val evento: Long,
    val conversa: String,
    val comando: String,
    val sha256Comando: String,
    val expiraEm: Long,
    val opcao: String? = null,
    /** Identificador do pedido no protocolo; vazio na prévia. */
    val requestUuid: String = "",
)
