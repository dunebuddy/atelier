package br.com.atelier.companion.platform.notifications

/**
 * Pendência que merece alerta. [eventoId] é estável (mesmo evento = mesma notificação) e os
 * campos de destino viram o deep-link para o cartão certo. [resumo] só aparece desbloqueado.
 */
data class AlertaPendencia(
    val eventoId: String,
    val tipo: TipoAlerta,
    val resumo: String,
    val pendenciaId: String = eventoId,
    val conversaUuid: String? = null,
    val canalUuid: String? = null,
)
