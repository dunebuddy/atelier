package br.com.atelier.companion.model

/**
 * Mensagem enviada enquanto o agente já trabalhava ("Na fila"). [pendente] marca o item otimista
 * (id negativo local) que ainda aguarda o id real do servidor; [falhou] marca um envio que não
 * pôde ser entregue e permanece visível com [erro] para reenviar, editar ou descartar.
 */
data class ItemFila(
    val id: Long,
    val texto: String,
    val pendente: Boolean = false,
    val falhou: Boolean = false,
    val erro: String? = null,
)
