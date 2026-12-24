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
    val atualizadaEm: String? = null,
    val mesaTitulo: String? = null,
    val emAba: Boolean? = null,
    val sessaoLigada: Boolean? = null,
) {
    /** Ativa = aberta no PC ou com o agente trabalhando. */
    val ativa: Boolean get() = aberta || emAndamento
}

fun MesaResumo.abaDaConversa(id: String) =
    abas.firstOrNull { it.tipo.lowercase() in listOf("conversa", "chat") && it.referencia == id }

fun List<MesaResumo>.mesaDaConversa(c: ConversaResumo) =
    firstOrNull { it.chave == c.mesaChave && it.abaDaConversa(c.id) != null }
        ?: firstOrNull { it.abaDaConversa(c.id) != null }

val ConversaResumo.aoVivo: Boolean
    get() = emAndamento || emAba == true || sessaoLigada == true ||
        (sessaoLigada == null && emAba == null && aberta)

fun detalheDaConversa(c: ConversaResumo, esperando: Boolean): String =
    listOfNotNull(
        c.agente?.let(NomeAgente::formatar),
        when {
            c.emAndamento -> "respondendo"
            esperando -> "aguardando você"
            c.aoVivo -> "ativa"
            else -> null
        },
    ).joinToString(" · ")


data class PaginaConversas(
    val conversas: List<ConversaResumo>,
    val proximoDeslocamento: Int? = null,
)
