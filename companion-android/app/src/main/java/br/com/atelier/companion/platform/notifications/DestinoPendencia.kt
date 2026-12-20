package br.com.atelier.companion.platform.notifications

import android.content.Intent

/** Destino lido do deep-link de uma notificação (extras da `MainActivity`). */
data class DestinoPendencia(
    val pendenciaId: String,
    val tipo: TipoAlerta,
    val conversaUuid: String?,
    val canalUuid: String?,
) {
    companion object {
        const val EXTRA_PENDENCIA = "pendencia_id"
        const val EXTRA_CONVERSA = "conversa_uuid"
        const val EXTRA_CANAL = "canal_uuid"
        const val EXTRA_TIPO = "tipo"

        fun de(intent: Intent?): DestinoPendencia? {
            val id = intent?.getStringExtra(EXTRA_PENDENCIA) ?: return null
            val tipo =
                TipoAlerta.entries.find { it.name == intent.getStringExtra(EXTRA_TIPO) }
                    ?: return null
            return DestinoPendencia(
                id,
                tipo,
                intent.getStringExtra(EXTRA_CONVERSA),
                intent.getStringExtra(EXTRA_CANAL),
            )
        }
    }
}
