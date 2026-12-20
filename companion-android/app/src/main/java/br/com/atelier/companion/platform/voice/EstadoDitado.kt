package br.com.atelier.companion.platform.voice

/** Situação do ditado, para o compositor de mensagens desenhar o microfone. */
sealed interface EstadoDitado {
    data object Ocioso : EstadoDitado

    /** Escutando; [parcial] é o texto reconhecido até agora (ao vivo). */
    data class Ouvindo(val parcial: String = "") : EstadoDitado
}
