package br.com.atelier.companion.model

import java.text.NumberFormat
import java.util.Locale

const val TAMANHO_CHUNK_ANEXO = 524_288L
const val MAX_BYTES_ANEXO = 67_108_864L
const val MAX_ANEXOS_MENSAGEM = 10

internal fun validarTamanhoAnexo(tamanho: Long, nome: String) {
    require(tamanho <= MAX_BYTES_ANEXO) { "$nome ultrapassa o limite de 64 MiB por anexo." }
    require(tamanho > 0L) { "$nome está vazio." }
}

internal fun validarQuantidadeAnexos(quantidade: Int) {
    require(quantidade <= MAX_ANEXOS_MENSAGEM) { "Você pode enviar até 10 anexos por mensagem." }
}

internal fun formatarTamanhoAnexo(bytes: Long): String {
    if (bytes < 1024) return "$bytes B"
    val miB = bytes >= 1024 * 1024
    val unidade = if (miB) "MiB" else "KiB"
    val divisor = if (miB) 1024.0 * 1024 else 1024.0
    val numero = NumberFormat.getNumberInstance(Locale.forLanguageTag("pt-BR")).apply {
        maximumFractionDigits = 1
    }
    return "${numero.format(bytes / divisor)} $unidade"
}
