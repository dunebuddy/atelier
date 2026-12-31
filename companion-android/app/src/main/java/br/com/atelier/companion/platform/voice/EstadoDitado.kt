package br.com.atelier.companion.platform.voice

import kotlinx.coroutines.flow.StateFlow

/** Origem do reconhecimento de voz em andamento. */
enum class OrigemDitado {
    PC,
    ANDROID,
}

/** Situação do ditado, para o compositor de mensagens desenhar o microfone. */
sealed interface EstadoDitado {
    data object Ocioso : EstadoDitado

    /**
     * Escutando; [parcial] é TODO o texto reconhecido até agora (trechos fechados + o que está
     * sendo falado). [origem] indica se o áudio está sendo transcrito no PC (silencioso) ou no
     * reconhecedor nativo do Android.
     */
    data class Ouvindo(
        val parcial: String = "",
        val origem: OrigemDitado = OrigemDitado.ANDROID,
    ) : EstadoDitado
}

/** Contrato comum para os motores de ditado (PC remoto, Android local e híbrido). */
interface ControladorDitado {
    val estado: StateFlow<EstadoDitado>

    fun iniciar(): Boolean

    fun encerrar()

    fun consumirEEncerrar(): String

    fun cancelar()

    fun liberar()
}
