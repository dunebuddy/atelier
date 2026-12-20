package br.com.atelier.companion.platform.voice

import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow

/**
 * Ditado sobre `SpeechRecognizer`, em pt-BR e preferindo reconhecimento local. Nunca envia nada:
 * o texto final vai para [aoTerminar] e fica editável no compositor. Usar só na thread principal.
 */
class DitadoAndroid(
    private val contexto: Context,
    private val aoTerminar: (texto: String, falha: Boolean) -> Unit,
) {
    private var reconhecedor: SpeechRecognizer? = null
    private var parcial = ""
    private val _estado = MutableStateFlow<EstadoDitado>(EstadoDitado.Ocioso)
    val estado: StateFlow<EstadoDitado> = _estado

    /** `false` em emuladores/aparelhos sem serviço de reconhecimento. */
    fun disponivel(): Boolean = SpeechRecognizer.isRecognitionAvailable(contexto)

    fun iniciar(): Boolean {
        if (!disponivel()) return false
        cancelar()
        parcial = ""
        val novo = criar()
        reconhecedor = novo
        novo.setRecognitionListener(ouvinte)
        _estado.value = EstadoDitado.Ouvindo()
        novo.startListening(
            Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE, "pt-BR")
                .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
                .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, true)
                .putExtra(RecognizerIntent.EXTRA_CALLING_PACKAGE, contexto.packageName)
        )
        return true
    }

    /** 2º toque: para de escutar e entrega o texto (final, ou o último parcial). */
    fun encerrar() {
        reconhecedor?.stopListening()
    }

    /** Descarta a escuta em curso sem entregar texto. */
    fun cancelar() {
        reconhecedor?.cancel()
        liberarReconhecedor()
        _estado.value = EstadoDitado.Ocioso
    }

    /** Libera o reconhecedor (`onDispose` / `onDestroy`). */
    fun liberar() = cancelar()

    private fun criar(): SpeechRecognizer =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            SpeechRecognizer.isOnDeviceRecognitionAvailable(contexto)
        ) SpeechRecognizer.createOnDeviceSpeechRecognizer(contexto)
        else SpeechRecognizer.createSpeechRecognizer(contexto)

    private fun liberarReconhecedor() {
        reconhecedor?.destroy()
        reconhecedor = null
    }

    private fun terminar(texto: String, falha: Boolean) {
        liberarReconhecedor()
        _estado.value = EstadoDitado.Ocioso
        aoTerminar(texto.trim(), falha)
    }

    private val ouvinte =
        object : RecognitionListener {
            override fun onPartialResults(parciais: Bundle?) {
                parciais?.primeiro()?.let {
                    parcial = it
                    _estado.value = EstadoDitado.Ouvindo(it)
                }
            }

            override fun onResults(resultados: Bundle?) {
                if (reconhecedor != null) terminar(resultados?.primeiro() ?: parcial, false)
            }

            override fun onError(erro: Int) {
                if (reconhecedor == null) return
                // Silêncio/sem correspondência não é falha: mantém o que já foi ouvido.
                val benigno =
                    erro == SpeechRecognizer.ERROR_NO_MATCH ||
                        erro == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
                terminar(parcial, !benigno)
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
