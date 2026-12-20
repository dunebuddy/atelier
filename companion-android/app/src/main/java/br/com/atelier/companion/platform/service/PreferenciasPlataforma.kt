package br.com.atelier.companion.platform.service

import android.content.Context

/** Escolhas do usuário sobre a camada de plataforma (hoje: alertas em segundo plano). */
class PreferenciasPlataforma(contexto: Context) {
    private val prefs = contexto.getSharedPreferences(ARQUIVO, Context.MODE_PRIVATE)

    var alertasEmSegundoPlano: Boolean
        get() = prefs.getBoolean(CHAVE_ALERTAS, false)
        set(valor) = prefs.edit().putBoolean(CHAVE_ALERTAS, valor).apply()

    /** Slug do tema escolhido (`Tema.slug`); nulo se o usuário nunca escolheu. */
    var temaSlug: String?
        get() = prefs.getString(CHAVE_TEMA, null)
        set(valor) = prefs.edit().putString(CHAVE_TEMA, valor).apply()

    /** Último `tema_ativo` do desktop, para "Seguir desktop" valer antes de reconectar. */
    var temaDesktopSlug: String?
        get() = prefs.getString(CHAVE_TEMA_DESKTOP, null)
        set(valor) = prefs.edit().putString(CHAVE_TEMA_DESKTOP, valor).apply()

    companion object {
        const val ARQUIVO = "plataforma"
        private const val CHAVE_ALERTAS = "alertas_segundo_plano"
        private const val CHAVE_TEMA = "tema_slug"
        private const val CHAVE_TEMA_DESKTOP = "tema_desktop_slug"
    }
}
