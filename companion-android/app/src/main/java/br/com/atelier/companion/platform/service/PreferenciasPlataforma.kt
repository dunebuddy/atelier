package br.com.atelier.companion.platform.service

import android.content.Context

/** Escolhas do usuário sobre a camada de plataforma (hoje: alertas em segundo plano). */
class PreferenciasPlataforma(contexto: Context) {
    private val prefs = contexto.getSharedPreferences(ARQUIVO, Context.MODE_PRIVATE)

    var alertasEmSegundoPlano: Boolean
        get() = prefs.getBoolean(CHAVE_ALERTAS, false)
        set(valor) = prefs.edit().putBoolean(CHAVE_ALERTAS, valor).apply()

    companion object {
        const val ARQUIVO = "plataforma"
        private const val CHAVE_ALERTAS = "alertas_segundo_plano"
    }
}
