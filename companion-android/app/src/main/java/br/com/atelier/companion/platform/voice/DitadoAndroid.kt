package br.com.atelier.companion.platform.voice

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Ditado fallback sobre `SpeechRecognizer`, em pt-BR e preferindo reconhecimento local. Nunca envia
 * nada: o texto final vai para [aoTerminar] e fica editável no compositor. Usar só na thread
 * principal.
 *
 * Em Android 13+ (API 33+) usa sessão segmentada (`EXTRA_SEGMENTED_SESSION`) para acumular trechos
 * sem reiniciar o reconhecedor. Em silêncio (`ERROR_SPEECH_TIMEOUT`/`ERROR_NO_MATCH`), encerra
 * silenciosamente preservando o texto já ditado — sem loop de reinícios nem apitos repetidos.
 */
class DitadoAndroid(
    private val contexto: Context,
    private val aoTerminar: (texto: String, falha: Boolean) -> Unit,
) : ControladorDitado {
    private val principal = Handler(Looper.getMainLooper())
    private val usaSessaoSegmentada = Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU
    private val motor = MotorDitadoContinuo(sessaoSegmentadaPadrao = usaSessaoSegmentada)
    private var reconhecedor: SpeechRecognizer? = null
    private var geracao = 0
    private val _estado = MutableStateFlow<EstadoDitado>(EstadoDitado.Ocioso)
    override val estado: StateFlow<EstadoDitado> = _estado

    private val reinicio = Runnable { reiniciarEscuta(recriar = recriarNoReinicio) }
    private var recriarNoReinicio = false
    private val prazoEncerrar = Runnable { aplicar(motor.aoPrazoDeEncerrar()) }

    /** `false` em emuladores/aparelhos sem serviço de reconhecimento. */
    fun disponivel(): Boolean = SpeechRecognizer.isRecognitionAvailable(contexto)

    override fun iniciar(): Boolean {
        if (!disponivel()) return false
        cancelar()
        motor.iniciar(sessaoSegmentada = usaSessaoSegmentada)
        _estado.value = EstadoDitado.Ouvindo(origem = OrigemDitado.ANDROID)
        return try {
            abrirReconhecedor()
            true
        } catch (_: RuntimeException) {
            motor.cancelar()
            liberarReconhecedor()
            _estado.value = EstadoDitado.Ocioso
            false
        }
    }

    /**
     * Toque em **Parar**: pede o resultado final e entrega tudo (trechos acumulados + parcial). Se o
     * SO não responder ao `stopListening()` em ~700 ms, entrega mesmo assim: nunca fica "Ouvindo".
     */
    override fun encerrar() {
        principal.removeCallbacks(reinicio)
        val decisao = motor.pedirEncerrar()
        if (decisao is MotorDitadoContinuo.Decisao.AguardarEntrega) {
            runCatching { reconhecedor?.stopListening() }
            principal.postDelayed(prazoEncerrar, decisao.prazoMs)
        } else aplicar(decisao)
    }

    /**
     * Enviar durante o ditado: devolve já o texto completo ouvido (acumulado + parcial), encerra o
     * motor, cancela reinício/prazo agendados e libera o reconhecedor. [aoTerminar] não dispara.
     */
    override fun consumirEEncerrar(): String {
        principal.removeCallbacks(reinicio)
        principal.removeCallbacks(prazoEncerrar)
        val ouvido = motor.consumirEEncerrar()
        geracao++
        runCatching { reconhecedor?.cancel() }
        liberarReconhecedor()
        _estado.value = EstadoDitado.Ocioso
        return ouvido
    }

    /** Descarta a escuta em curso sem entregar texto. */
    override fun cancelar() {
        principal.removeCallbacks(reinicio)
        principal.removeCallbacks(prazoEncerrar)
        motor.cancelar()
        geracao++
        runCatching { reconhecedor?.cancel() }
        liberarReconhecedor()
        _estado.value = EstadoDitado.Ocioso
    }

    /** Libera o reconhecedor (`onDispose` / `onDestroy`). */
    override fun liberar() = cancelar()

    private fun aplicar(decisao: MotorDitadoContinuo.Decisao) {
        when (decisao) {
            MotorDitadoContinuo.Decisao.Ignorar -> Unit
            is MotorDitadoContinuo.Decisao.AguardarEntrega -> Unit
            is MotorDitadoContinuo.Decisao.Atualizar ->
                _estado.value = EstadoDitado.Ouvindo(decisao.texto, OrigemDitado.ANDROID)
            is MotorDitadoContinuo.Decisao.Reiniciar -> {
                _estado.value = EstadoDitado.Ouvindo(decisao.texto, OrigemDitado.ANDROID)
                recriarNoReinicio = decisao.recriar
                principal.removeCallbacks(reinicio)
                principal.postDelayed(reinicio, decisao.atrasoMs)
            }
            is MotorDitadoContinuo.Decisao.Terminar -> {
                principal.removeCallbacks(reinicio)
                principal.removeCallbacks(prazoEncerrar)
                geracao++
                runCatching { reconhecedor?.cancel() }
                liberarReconhecedor()
                _estado.value = EstadoDitado.Ocioso
                aoTerminar(decisao.texto.trim(), decisao.falha)
            }
        }
    }

    private fun reiniciarEscuta(recriar: Boolean) {
        motor.aoReiniciou()
        if (!motor.ouvindoContinuo) return
        try {
            if (recriar || reconhecedor == null) {
                geracao++
                runCatching { reconhecedor?.cancel() }
                liberarReconhecedor()
                abrirReconhecedor()
            } else reconhecedor?.startListening(intencao())
        } catch (_: RuntimeException) {
            // reconhecedor travado: recria uma vez; se falhar de novo é erro fatal
            try {
                geracao++
                liberarReconhecedor()
                abrirReconhecedor()
            } catch (_: RuntimeException) {
                aplicar(motor.aoErro(SpeechRecognizer.ERROR_CLIENT))
            }
        }
    }

    private fun abrirReconhecedor() {
        val novo = criar()
        reconhecedor = novo
        novo.setRecognitionListener(ouvinte(geracao))
        novo.startListening(intencao())
    }

    private fun intencao(): Intent =
        Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE, "pt-BR")
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true)
            .putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, contexto.packageName)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, 10_000L)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_POSSIBLY_COMPLETE_SILENCE_LENGTH_MILLIS, 8_000L)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_MINIMUM_LENGTH_MILLIS, 60_000L)
            .apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    putExtra(
                        RecognizerIntent.EXTRA_SEGMENTED_SESSION,
                        RecognizerIntent.EXTRA_SPEECH_INPUT_MINIMUM_LENGTH_MILLIS,
                    )
                }
            }

    private fun criar(): SpeechRecognizer =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            SpeechRecognizer.isOnDeviceRecognitionAvailable(contexto)
        ) SpeechRecognizer.createOnDeviceSpeechRecognizer(contexto)
        else SpeechRecognizer.createSpeechRecognizer(contexto)

    private fun liberarReconhecedor() {
        runCatching { reconhecedor?.destroy() }
        reconhecedor = null
    }

    /** `daGeracao` descarta callbacks atrasados de um reconhecedor já substituído/cancelado. */
    private fun ouvinte(daGeracao: Int) =
        object : RecognitionListener {
            private fun vivo() = daGeracao == geracao

            override fun onPartialResults(parciais: Bundle?) {
                if (vivo()) parciais?.primeiro()?.let { aplicar(motor.aoParcial(it)) }
            }

            override fun onSegmentResults(segmentResults: Bundle) {
                if (vivo()) aplicar(motor.aoSegmento(segmentResults.primeiro()))
            }

            override fun onEndOfSegmentedSession() {
                if (vivo()) aplicar(motor.aoFimSessaoSegmentada())
            }

            override fun onResults(resultados: Bundle?) {
                if (vivo()) aplicar(motor.aoResultados(resultados?.primeiro()))
            }

            override fun onError(erro: Int) {
                if (vivo()) aplicar(motor.aoErro(erro))
            }

            override fun onReadyForSpeech(params: Bundle?) {}
            override fun onBeginningOfSpeech() {}
            override fun onRmsChanged(rmsdB: Float) {}
            override fun onBufferReceived(buffer: ByteArray?) {}
            override fun onEndOfSpeech() {}
            override fun onEvent(eventType: Int, params: Bundle?) {}
        }

    private fun Bundle.primeiro(): String? =
        getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull()
}
