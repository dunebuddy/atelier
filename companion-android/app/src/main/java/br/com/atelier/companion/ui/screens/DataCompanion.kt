package br.com.atelier.companion.ui.screens

import java.time.LocalDate
import java.time.LocalDateTime
import java.time.OffsetDateTime
import java.time.ZonedDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale

private val horaCurta = DateTimeFormatter.ofPattern("HH:mm")
private val diaMes = DateTimeFormatter.ofPattern("d MMM", Locale.forLanguageTag("pt-BR"))

internal fun dataCurta(valor: String, foto: Boolean = false, agora: ZonedDateTime = ZonedDateTime.now()): String {
    val iso = valor.trim().replace(' ', 'T')
    val dataHora = runCatching { OffsetDateTime.parse(iso).atZoneSameInstant(agora.zone) }
        .recoverCatching { LocalDateTime.parse(iso).atZone(agora.zone) }.getOrNull()
    val dia = dataHora?.toLocalDate() ?: runCatching { LocalDate.parse(iso) }.getOrNull() ?: return valor
    val hoje = agora.toLocalDate()
    val hora = dataHora?.format(horaCurta)
    if (dia == hoje && hora != null) return hora
    if (!foto && dia == hoje.minusDays(1)) return "Ontem"
    val data = dia.format(diaMes).trimEnd('.') + if (dia.year != hoje.year) " ${dia.year}" else ""
    return if (foto && hora != null) "$data às $hora" else data
}
