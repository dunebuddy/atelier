package br.com.atelier.companion.model

/**
 * Resolve a conversa a exibir com segurança: a escolhida, se ainda existir na lista; senão a
 * primeira; `null` quando o workspace não tem conversa (ou a lista ainda está carregando).
 */
fun escolherConversa(conversas: List<ConversaResumo>, id: String?): ConversaResumo? =
    conversas.firstOrNull { it.id == id } ?: conversas.firstOrNull()
