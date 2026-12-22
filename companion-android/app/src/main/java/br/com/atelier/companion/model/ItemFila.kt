package br.com.atelier.companion.model

/**
 * Mensagem enviada enquanto o agente já trabalhava ("Na fila"). [pendente] marca o item otimista
 * (id negativo local) que ainda aguarda o id real do servidor; o próximo `meta.fila` o reconcilia.
 */
data class ItemFila(val id: Long, val texto: String, val pendente: Boolean = false)
