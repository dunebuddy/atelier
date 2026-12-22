package br.com.atelier.companion.platform.voice

/** Situação do ditado, para o compositor de mensagens desenhar o microfone. */
sealed interface EstadoDitado {
    data object Ocioso : EstadoDitado

    /** Escutando; [parcial] é TODO o texto reconhecido até agora (trechos fechados + o que está sendo falado). */
    data class Ouvindo(val parcial: String = "") : EstadoDitado
}
