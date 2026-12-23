package br.com.atelier.companion.model

data class ConversaResumo(
    val id: String,
    val titulo: String,
    val mandatarioDeviceId: String,
    val capacidades: CapacidadesConversa,
    val emAndamento: Boolean = false,
    val temPastaTrabalho: Boolean = false,
    val temPlano: Boolean = false,
    /** Conversa de um workspace ligado no PC. Ausente no JSON = `true` (o servidor só lista as vivas). */
    val aberta: Boolean = true,
    /** Id do agente real (`antigravity`, `claude-code`, `codex`…); `null` enquanto o PC não disse. */
    val agente: String? = null,
    val mesaChave: String? = null,
    val documentoCodigo: String? = null,
    val documentoTitulo: String? = null,
) {
    /** Ativa = aberta no PC ou com o agente trabalhando. */
    val ativa: Boolean get() = aberta || emAndamento
}
