package br.com.atelier.companion.model

data class AbaMesa(
    val tipo: String,
    val titulo: String,
    val refId: String? = null,
    val ativa: Boolean = false,
)

data class MesaResumo(
    val chave: String,
    val titulo: String,
    val documentoCodigo: String? = null,
    val documentoTipo: String? = null,
    val aberta: Boolean = false,
    val ativa: Boolean = false,
    val conversasAtivas: Int = 0,
    val totalConversas: Int = 0,
    val pendencias: Int = 0,
    val terminaisAtivos: Int = 0,
    val abas: List<AbaMesa> = emptyList(),
)
