package br.com.atelier.companion.model

data class ConversaResumo(
    val id: String,
    val titulo: String,
    val mandatarioDeviceId: String,
    val capacidades: CapacidadesConversa,
    val emAndamento: Boolean = false,
    val temWorkspace: Boolean = false,
    val temPlano: Boolean = false,
)
