package br.com.atelier.companion.model

data class AbaMesa(
    val tipo: String,
    val titulo: String,
    val refId: String? = null,
    val ativa: Boolean = false,
    val abaId: String? = null,
    val docCodigo: String? = null,
    val conversaUuid: String? = null,
    val terminalId: String? = null,
    val agente: String? = null,
    val emAndamento: Boolean = false,
    val pendencias: Int = 0,
    val arquivoCaminho: String? = null,
    val arquivoLegivel: Boolean? = null,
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
    val abasFonte: String? = null,
    val abasEm: String? = null,
    val conversasLigadas: List<String> = emptyList(),
    val terminais: List<String> = emptyList(),
    val arquivada: Boolean = false,
)

val AbaMesa.referencia: String?
    get() = when (tipo.lowercase()) {
        "documento" -> docCodigo ?: refId
        "conversa", "chat" -> conversaUuid ?: refId
        "terminal" -> terminalId?.takeIf { it.isNotBlank() }
        "arquivo" -> arquivoCaminho ?: refId
        else -> refId
    }

val AbaMesa.identidade: String get() = abaId ?: "$tipo:${referencia ?: titulo}"

fun MesaResumo.selecionarAba(id: String?): AbaMesa? =
    abas.firstOrNull { it.identidade == id } ?: abas.firstOrNull { it.ativa } ?: abas.firstOrNull()

fun List<MesaResumo>.separarBancadas() =
    filterNot { it.arquivada }.partition { it.chave == "geral" || it.aberta }

fun MesaResumo.abrirAba(aba: AbaMesa): MesaResumo {
    if (abas.any { it.tipo.equals(aba.tipo, true) && it.referencia == aba.referencia }) return this
    return copy(abas = abas + aba)
}
