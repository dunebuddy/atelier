package br.com.atelier.companion.model

/**
 * Primeira etapa do ingresso direto por Nome/IP: o [sas] de 6 dígitos que o celular mostra
 * enquanto o usuário confere e clica Aceitar no PC.
 */
data class DesafioIngresso(
    val sessaoId: String,
    val sas: String,
    val nomeServidor: String,
    val enderecoResolvido: String,
) {
    /** `482917` → `482 917`, como aparece no PC. */
    val sasAgrupado: String
        get() = sas.filterNot { it.isWhitespace() }.let { if (it.length == 6) "${it.take(3)} ${it.drop(3)}" else sas }
}
