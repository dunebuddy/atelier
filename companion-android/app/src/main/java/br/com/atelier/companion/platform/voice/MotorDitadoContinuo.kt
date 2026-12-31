package br.com.atelier.companion.platform.voice

/**
 * Máquina de estados do ditado fallback via `SpeechRecognizer` (pura, testável em JVM).
 *
 * - Em Android 13+ (API 33+) com sessão segmentada ativa: cada `onSegmentResults` acumula o trecho
 *   sem reiniciar a sessão (zero apitos extras), e `onEndOfSegmentedSession` encerra preservando tudo.
 * - Em API < 33: reinicia apenas quando `onResults` devolve texto novo.
 * - Em silêncio (`ERROR_SPEECH_TIMEOUT` / `ERROR_NO_MATCH`): **nunca** reinicia em loop — encerra
 *   silenciosamente preservando todo o texto já ditado no campo (0 apitos repetidos).
 */
class MotorDitadoContinuo(
    private val sessaoSegmentadaPadrao: Boolean = false,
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
    private var sessaoSegmentadaAtiva = sessaoSegmentadaPadrao
    private var jaRecriouPorBusy = false
    private var reinicioPendente = false
    private var encerrando = false

    /** `true` entre [iniciar] e o fim (Parar, Cancelar, silêncio ou erro fatal). */
    var ouvindoContinuo: Boolean = false
        private set

    val texto: String
        get() = acumulador.combinado

    fun iniciar(sessaoSegmentada: Boolean = sessaoSegmentadaPadrao) {
        acumulador.limpar()
        sessaoSegmentadaAtiva = sessaoSegmentada
        jaRecriouPorBusy = false
        reinicioPendente = false
        encerrando = false
        ouvindoContinuo = true
    }

    fun aoParcial(parcial: String): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        if (parcial.isBlank()) return Decisao.Ignorar
        acumulador.definirParcial(parcial)
        jaRecriouPorBusy = false
        return Decisao.Atualizar(acumulador.combinado)
    }

    /** `onSegmentResults` (Android 13+): acumula o segmento mantendo a sessão aberta, sem reiniciar. */
    fun aoSegmento(resultado: String?): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        acumulador.fecharTrecho(resultado)
        jaRecriouPorBusy = false
        return if (encerrando) terminar(falha = false) else Decisao.Atualizar(acumulador.combinado)
    }

    /** `onEndOfSegmentedSession` (Android 13+): encerra preservando tudo o que foi ditado. */
    fun aoFimSessaoSegmentada(): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        acumulador.preservarParcial()
        return terminar(falha = false)
    }

    fun aoResultados(resultado: String?): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        val antes = acumulador.combinado
        acumulador.fecharTrecho(resultado)
        val houveTextoNovo = !resultado.isNullOrBlank() || acumulador.combinado != antes
        if (encerrando || sessaoSegmentadaAtiva || !houveTextoNovo) {
            return terminar(falha = false)
        }
        jaRecriouPorBusy = false
        return reiniciar(ATRASO_APOS_RESULTADO_MS)
    }

    fun aoErro(codigo: Int): Decisao {
        if (!ouvindoContinuo) return Decisao.Ignorar
        acumulador.preservarParcial()
        return when (codigo) {
            ERROR_SPEECH_TIMEOUT,
            ERROR_NO_MATCH,
            -> {
                // Silêncio ou sem correspondência: encerra silenciosamente preservando o texto
                // já ditado, sem loop de reinícios nem apitos repetidos.
                terminar(falha = false)
            }
            ERROR_RECOGNIZER_BUSY -> {
                if (encerrando || jaRecriouPorBusy) {
                    terminar(falha = false)
                } else {
                    jaRecriouPorBusy = true
                    reiniciar(ATRASO_APOS_ERRO_MS, recriar = true)
                }
            }
            else -> {
                // Permissão, rede, áudio, servidor…: para já, entregando o que já foi ouvido.
                terminar(falha = true)
            }
        }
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
        jaRecriouPorBusy = false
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
        jaRecriouPorBusy = false
        acumulador.limpar()
        return Decisao.Terminar(entrega, falha)
    }

    companion object {
        const val ATRASO_APOS_RESULTADO_MS = 80L
        const val ATRASO_APOS_ERRO_MS = 150L
        const val PRAZO_ENCERRAR_MS = 700L

        // Espelham `SpeechRecognizer.ERROR_*` (constantes do SDK, validadas em teste).
        const val ERROR_SPEECH_TIMEOUT = 6
        const val ERROR_NO_MATCH = 7
        const val ERROR_RECOGNIZER_BUSY = 8
    }
}
