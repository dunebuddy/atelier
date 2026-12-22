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
 * Ditado sobre `SpeechRecognizer`, em pt-BR e preferindo reconhecimento local. Nunca envia nada:
 * o texto final vai para [aoTerminar] e fica editável no compositor. Usar só na thread principal.
 *
 * Escuta **contínua**: o reconhecedor do Android corta na primeira pausa de 2–3 s, então cada
 * `onResults`/`ERROR_SPEECH_TIMEOUT`/`ERROR_NO_MATCH` só acumula o trecho e reinicia a escuta. O
 * ditado termina apenas em [encerrar] (Parar), [cancelar] ou erro fatal. A lógica de decisão vive
 * em [MotorDitadoContinuo] (testada em JVM); aqui fica só a cola com o framework.
 */
class DitadoAndroid(
    private val contexto: Context,
    private val aoTerminar: (texto: String, falha: Boolean) -> Unit,
) {
    private val principal = Handler(Looper.getMainLooper())
    private val motor = MotorDitadoContinuo()
    private var reconhecedor: SpeechRecognizer? = null
    private var geracao = 0
    private val _estado = MutableStateFlow<EstadoDitado>(EstadoDitado.Ocioso)
    val estado: StateFlow<EstadoDitado> = _estado

    private val reinicio = Runnable { reiniciarEscuta(recriar = recriarNoReinicio) }
    private var recriarNoReinicio = false
    private val prazoEncerrar = Runnable { aplicar(motor.aoPrazoDeEncerrar()) }

    /** `false` em emuladores/aparelhos sem serviço de reconhecimento. */
    fun disponivel(): Boolean = SpeechRecognizer.isRecognitionAvailable(contexto)

    fun iniciar(): Boolean {
        if (!disponivel()) return false
        cancelar()
        motor.iniciar()
        _estado.value = EstadoDitado.Ouvindo()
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
    fun encerrar() {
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
    fun consumirEEncerrar(): String {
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
    fun cancelar() {
        principal.removeCallbacks(reinicio)
        principal.removeCallbacks(prazoEncerrar)
        motor.cancelar()
        geracao++
        runCatching { reconhecedor?.cancel() }
        liberarReconhecedor()
        _estado.value = EstadoDitado.Ocioso
    }

    /** Libera o reconhecedor (`onDispose` / `onDestroy`). */
    fun liberar() = cancelar()

    private fun aplicar(decisao: MotorDitadoContinuo.Decisao) {
        when (decisao) {
            MotorDitadoContinuo.Decisao.Ignorar -> Unit
            is MotorDitadoContinuo.Decisao.AguardarEntrega -> Unit
            is MotorDitadoContinuo.Decisao.Atualizar -> _estado.value = EstadoDitado.Ouvindo(decisao.texto)
            is MotorDitadoContinuo.Decisao.Reiniciar -> {
                _estado.value = EstadoDitado.Ouvindo(decisao.texto)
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
            // Pedido de tolerância a pausas longas; vários reconhecedores ignoram. O que garante o
            // ditado sem corte é o reinício automático em [MotorDitadoContinuo].
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS, 10_000L)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_POSSIBLY_COMPLETE_SILENCE_LENGTH_MILLIS, 8_000L)
            .putExtra(RecognizerIntent.EXTRA_SPEECH_INPUT_MINIMUM_LENGTH_MILLIS, 60_000L)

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
