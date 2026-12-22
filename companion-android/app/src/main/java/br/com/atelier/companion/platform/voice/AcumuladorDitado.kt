package br.com.atelier.companion.platform.voice

/**
 * Junta os trechos reconhecidos de uma escuta contínua (puro, testável em JVM).
 *
 * O `SpeechRecognizer` entrega um `onResults` a cada pausa; cada trecho vai para [acumulado] com
 * um espaço limpo e sem duplicar o que o motor repetir. O [parcial] é o que está sendo falado
 * agora, ainda não fechado.
 */
class AcumuladorDitado {
    var acumulado: String = ""
        private set
    var parcial: String = ""
        private set

    /** Tudo o que o Paulo falou até agora: trechos fechados + o parcial ao vivo. */
    val combinado: String
        get() = junta(acumulado, parcial)

    val temTexto: Boolean
        get() = combinado.isNotBlank()

    fun definirParcial(texto: String) {
        parcial = texto.trim()
    }

    /** `onResults`: fecha o trecho com o resultado final (ou, se vier vazio, com o último parcial). */
    fun fecharTrecho(resultado: String?) {
        val trecho = resultado?.trim().orEmpty().ifEmpty { parcial }
        parcial = ""
        acrescentar(trecho)
    }

    /** Silêncio/sem correspondência no meio da frase: o último parcial não pode se perder. */
    fun preservarParcial() = fecharTrecho(null)

    fun limpar() {
        acumulado = ""
        parcial = ""
    }

    private fun acrescentar(trecho: String) {
        val novo = trecho.trim()
        if (novo.isEmpty()) return
        acumulado =
            when {
                acumulado.isEmpty() -> novo
                // o motor repetiu o trecho que já está no fim
                acumulado.endsWith(novo, ignoreCase = true) -> acumulado
                // o motor devolveu o texto cumulativo (já contém o que tínhamos)
                novo.startsWith(acumulado, ignoreCase = true) -> novo
                else -> junta(acumulado, novo)
            }
    }

    private fun junta(a: String, b: String): String =
        when {
            a.isBlank() -> b.trim()
            b.isBlank() -> a.trim()
            else -> "${a.trim()} ${b.trim()}"
        }
}
