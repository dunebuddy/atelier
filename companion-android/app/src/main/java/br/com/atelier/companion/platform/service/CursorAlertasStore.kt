package br.com.atelier.companion.platform.service

import android.content.Context
import android.content.SharedPreferences

/**
 * Cursor persistente de alertas: último evento processado e ids já notificados. Serve ao
 * Foreground Service e a um futuro UnifiedPush/ntfy, sem repetir alerta após reiniciar o processo.
 * Fica em SharedPreferences privado; o app não entra em backup.
 */
class CursorAlertasStore(private val prefs: SharedPreferences) {
    constructor(contexto: Context) : this(contexto.getSharedPreferences(ARQUIVO, Context.MODE_PRIVATE))

    var cursor: Long
        get() = prefs.getLong(CHAVE_CURSOR, 0)
        private set(valor) = prefs.edit().putLong(CHAVE_CURSOR, valor).apply()

    /** O cursor só anda para frente. */
    fun avancar(para: Long) {
        if (para > cursor) cursor = para
    }

    fun jaNotificado(eventoId: String): Boolean = eventoId in notificados()

    /** Registra o id; guarda só os [LIMITE] mais recentes. */
    fun marcarNotificado(eventoId: String) {
        val lista = notificados().filterNot { it == eventoId } + eventoId
        prefs.edit().putString(CHAVE_IDS, lista.takeLast(LIMITE).joinToString("\n")).apply()
    }

    private fun notificados(): List<String> =
        prefs.getString(CHAVE_IDS, "").orEmpty().split('\n').filter { it.isNotEmpty() }

    companion object {
        private const val ARQUIVO = "alertas_cursor"
        private const val CHAVE_CURSOR = "cursor"
        private const val CHAVE_IDS = "notificados"
        private const val LIMITE = 200
    }
}
