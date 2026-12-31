package br.com.atelier.companion.data.wire

import android.util.Log

/** Os campos dos registros são identificadores reduzidos, contadores e estados do protocolo. */
internal fun registrarLogCompanion(evento: String, campos: String, falha: Boolean = false) {
    try {
        if (falha) Log.w("AtelierCompanion", "$evento $campos")
        else Log.i("AtelierCompanion", "$evento $campos")
    } catch (_: RuntimeException) {
        // O Log do Android é um stub em testes de JVM.
    }
}
