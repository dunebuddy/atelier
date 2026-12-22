package br.com.atelier.companion.platform.voice

/**
 * Máquina de estados da escuta contínua (pura, testável em JVM, sem framework Android).
 *
 * O `SpeechRecognizer` corta a escuta na primeira pausa de 2–3 s (`onResults`, ou
 * `ERROR_SPEECH_TIMEOUT`/`ERROR_NO_MATCH`). Aqui isso nunca encerra o ditado: o motor acumula o
 * que foi ouvido e manda reiniciar a escuta. Só termina por [pedirEncerrar] (Parar), [cancelar],
 * erro fatal ou excesso de silêncio total.
 */
class MotorDitadoContinuo(
    private val maxErrosSemFala: Int = MAX_ERROS_SEM_FALA,
) {
    sealed interface Decisao {
        /** Nada a fazer (callback atrasado de uma escuta já encerrada/cancelada). */
        data object Ignorar : Decisao

        /** Só atualizar a prévia ao vivo. */
        data class Atualizar(val texto: String) : Decisao

        /** Atualizar a prévia e reiniciar a escuta depois de [atrasoMs]. */
        data class Reiniciar(val atrasoMs: Long, val texto: String, val recriar: Boolean = false) : Decisao

        /** `stopListening()` pedido: esperar o `onResults` por [prazoMs]; sem ele, [aoPrazoDeEncerrar]. */
        data class AguardarEntrega(val prazoMs: Long) : Decisao

        /** Fim: entregar [texto] (pode ser vazio). [falha] = erro fatal (aviso ao usuário). */
        data class Terminar(val texto: String, val falha: Boolean) : Decisao
    }

    private val acumulador = AcumuladorDitado()
    private var errosSemFala = 0
    private var reinicioPendente = false
    private var encerrando = false

    /** `true` entre [iniciar] e o fim (Parar, Cancelar ou erro fatal). */
    var ouvindoContinuo: Boolean = false
        private set

    val texto: String
        get() = acumulador.combinado

    fun iniciar() {
        acumulador.limpar()
        errosSemFala = 0
        reinicioPendente = false
        encerrando = false
        ouvindoContinuo = true
    }

    fun aoParcial(parcial: String): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        if (parcial.isBlank()) return Decisao.Ignorar
        acumulador.definirParcial(parcial)
        errosSemFala = 0
        return Decisao.Atualizar(acumulador.combinado)
    }

    fun aoResultados(resultado: String?): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        val antes = acumulador.combinado
        acumulador.fecharTrecho(resultado)
        if (acumulador.combinado != antes || !resultado.isNullOrBlank()) errosSemFala = 0
        return if (encerrando) terminar(falha = false) else reiniciar(ATRASO_APOS_RESULTADO_MS)
    }

    fun aoErro(codigo: Int): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        if (codigo !in ERROS_BENIGNOS) {
            // permissão, rede, áudio, servidor…: para já, mas entrega o que já foi ouvido
            acumulador.preservarParcial()
            return terminar(falha = true)
        }
        val falou = acumulador.parcial.isNotBlank()
        acumulador.preservarParcial()
        if (encerrando) return terminar(falha = false)
        if (falou) errosSemFala = 0 else errosSemFala++
        if (errosSemFala >= maxErrosSemFala) return terminar(falha = false)
        return reiniciar(ATRASO_APOS_ERRO_MS, recriar = codigo == ERROR_RECOGNIZER_BUSY)
    }

    /** O Paulo tocou em **Parar**. */
    fun pedirEncerrar(): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        encerrando = true
        // entre dois trechos o reconhecedor está parado: não há `onResults` para esperar
        if (reinicioPendente) {
            reinicioPendente = false
            acumulador.preservarParcial()
            return terminar(falha = false)
        }
        return Decisao.AguardarEntrega(PRAZO_ENCERRAR_MS)
    }

    /**
     * Enviar direto durante o ditado: devolve já tudo o que foi ouvido (acumulado + parcial) e
     * encerra sem nenhuma decisão posterior ([Decisao.Terminar] nunca virá): sem duplicar texto.
     */
    fun consumirEEncerrar(): String {
        val entrega = acumulador.combinado.trim()
        cancelar()
        return entrega
    }

    /** O SO não entregou `onResults` depois do `stopListening()`: fecha com o que há. */
    fun aoPrazoDeEncerrar(): Decisao {
        if (!ouvindoContinuo || !encerrando) return Decisao.Ignorar
        acumulador.preservarParcial()
        return terminar(falha = false)
    }

    /** O reinício agendado foi executado. */
    fun aoReiniciou() {
        reinicioPendente = false
    }

    /** O Paulo tocou em **Cancelar**: descarta tudo. */
    fun cancelar() {
        ouvindoContinuo = false
        reinicioPendente = false
        encerrando = false
        errosSemFala = 0
        acumulador.limpar()
    }

    private fun reiniciar(atrasoMs: Long, recriar: Boolean = false): Decisao {
        reinicioPendente = true
        return Decisao.Reiniciar(atrasoMs, acumulador.combinado, recriar)
    }

    private fun terminar(falha: Boolean): Decisao {
        val entrega = acumulador.combinado.trim()
        ouvindoContinuo = false
        reinicioPendente = false
        encerrando = false
        acumulador.limpar()
        return Decisao.Terminar(entrega, falha)
    }

    companion object {
        const val ATRASO_APOS_RESULTADO_MS = 80L
        const val ATRASO_APOS_ERRO_MS = 150L
        const val PRAZO_ENCERRAR_MS = 700L
        const val MAX_ERROS_SEM_FALA = 6

        // Espelham `SpeechRecognizer.ERROR_*` (constantes do SDK, validadas em teste).
        const val ERROR_SPEECH_TIMEOUT = 6
        const val ERROR_NO_MATCH = 7
        const val ERROR_RECOGNIZER_BUSY = 8
        val ERROS_BENIGNOS = setOf(ERROR_SPEECH_TIMEOUT, ERROR_NO_MATCH, ERROR_RECOGNIZER_BUSY)
    }
}
