package br.com.atelier.companion.platform.notifications

/**
 * Compara as pendências atuais com as já conhecidas: avisa as novas (uma vez por `eventoId`,
 * mesmo depois de reiniciar o processo) e cancela a notificação das que sumiram, seja porque
 * foram resolvidas neste celular ou no PC. A primeira chamada só estabelece a linha de base.
 */
class SincronizadorAlertas(
    private val alertar: (AlertaPendencia) -> Boolean,
    private val cancelar: (String) -> Unit,
    private val jaNotificado: (String) -> Boolean,
    private val marcarNotificado: (String) -> Unit,
) {
    private var conhecidos: Set<String>? = null

    /** [avisar] é `false` com o app aberto ou com os alertas desligados: nada de notificação. */
    fun sincronizar(atuais: List<AlertaPendencia>, avisar: Boolean) {
        val ids = atuais.map { it.eventoId }.toSet()
        val anteriores = conhecidos
        conhecidos = ids
        if (anteriores == null) return
        (anteriores - ids).forEach(cancelar)
        if (!avisar) return
        atuais
            .filter { it.eventoId !in anteriores && !jaNotificado(it.eventoId) }
            .forEach { if (alertar(it)) marcarNotificado(it.eventoId) }
    }
}
