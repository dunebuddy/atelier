package br.com.atelier.companion.platform.voice

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import br.com.atelier.companion.data.CompanionRepository
import java.io.ByteArrayOutputStream
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.sqrt
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull

/** Fonte de áudio PCM16 little-endian 16 kHz mono (abstraída para testes unitários na JVM). */
interface FonteAudioPcm {
    fun iniciar(): Boolean

    /** Lê bytes PCM16 para [destino]; retorna >0 bytes lidos, 0 se sem dados, ou <0 se encerrada. */
    fun ler(destino: ByteArray): Int

    /** Pede a parada da captura e desbloqueia uma leitura em andamento. */
    fun parar()

    /** Libera o gravador depois que a última leitura retornou. */
    fun liberar()
}

/**
 * Captura silenciosa via [AudioRecord] (zero beep do sistema).
 * Prefere `VOICE_RECOGNITION` e cai para `MIC` se o aparelho não suportar.
 */
class FonteAudioAndroid : FonteAudioPcm {
    private val trava = Any()
    private var gravador: AudioRecord? = null
    private var parado = false

    @SuppressLint("MissingPermission")
    override fun iniciar(): Boolean {
        val minBuf =
            AudioRecord.getMinBufferSize(
                DitadoRemotoPc.TAXA_AMOSTRAGEM_HZ,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
        if (minBuf <= 0) return false
        val tamanhoBuffer = maxOf(minBuf * 2, DitadoRemotoPc.BYTES_BLOCO_500MS * 2)
        val fontes =
            intArrayOf(
                MediaRecorder.AudioSource.VOICE_RECOGNITION,
                MediaRecorder.AudioSource.MIC,
            )
        for (fonte in fontes) {
            val rec =
                runCatching {
                    AudioRecord(
                        fonte,
                        DitadoRemotoPc.TAXA_AMOSTRAGEM_HZ,
                        AudioFormat.CHANNEL_IN_MONO,
                        AudioFormat.ENCODING_PCM_16BIT,
                        tamanhoBuffer,
                    )
                }.getOrNull() ?: continue
            if (rec.state == AudioRecord.STATE_INITIALIZED) {
                val ok =
                    runCatching {
                        rec.startRecording()
                        rec.recordingState == AudioRecord.RECORDSTATE_RECORDING
                    }.getOrDefault(false)
                if (ok) {
                    synchronized(trava) {
                        gravador = rec
                        parado = false
                    }
                    return true
                }
            }
            runCatching { rec.release() }
        }
        return false
    }

    override fun ler(destino: ByteArray): Int {
        val rec = synchronized(trava) { gravador?.takeUnless { parado } } ?: return -1
        return runCatching { rec.read(destino, 0, destino.size) }.getOrDefault(-1)
    }

    override fun parar() {
        synchronized(trava) {
            val rec = gravador ?: return
            if (parado) return
            parado = true
            runCatching { rec.stop() }
        }
    }

    override fun liberar() {
        synchronized(trava) {
            val rec = gravador ?: return
            gravador = null
            runCatching { rec.release() }
        }
    }
}

/** Calcula o RMS (0..32768) de amostras PCM16 little-endian. */
fun calcularRmsPcm16(pcm16: ByteArray, inicio: Int = 0, tamanho: Int = pcm16.size - inicio): Double {
    val bytesValidos = (tamanho.coerceAtMost(pcm16.size - inicio)).coerceAtLeast(0) and 1.inv()
    if (bytesValidos <= 0) return 0.0
    var somaQuadrados = 0.0
    var i = inicio
    val fim = inicio + bytesValidos
    while (i < fim) {
        val lo = pcm16[i].toInt() and 0xFF
        val hi = pcm16[i + 1].toInt() shl 8
        val amostra = (lo or hi).toShort().toDouble()
        somaQuadrados += amostra * amostra
        i += 2
    }
    val numAmostras = bytesValidos / 2
    return sqrt(somaQuadrados / numAmostras)
}

/** Buffer PCM16 thread-safe entre a captura contínua e o envio sequencial ao PC. */
internal class BufferAudioPcm(
    private val capacidadeMaximaBytes: Int = DitadoRemotoPc.CAPACIDADE_MAXIMA_BUFFER_BYTES,
) {
    private val trava = Any()
    private val saida = ByteArrayOutputStream()

    fun escrever(dados: ByteArray, tamanho: Int) {
        if (tamanho <= 0) return
        synchronized(trava) {
            saida.write(dados, 0, tamanho)
            if (saida.size() > capacidadeMaximaBytes) {
                val tudo = saida.toByteArray()
                val excesso = (tudo.size - capacidadeMaximaBytes + 1) and 1.inv()
                saida.reset()
                if (excesso < tudo.size) {
                    saida.write(tudo, excesso, tudo.size - excesso)
                }
            }
        }
    }

    fun tamanho(): Int = synchronized(trava) { saida.size() }

    /** Retira até [maxBytes] mantendo alinhamento par (amostras de 16 bits); preserva o restante. */
    fun drenarAte(maxBytes: Int): ByteArray =
        synchronized(trava) {
            val total = saida.size()
            if (total < 2) return ByteArray(0)
            val limite = minOf(total, maxBytes) and 1.inv()
            if (limite <= 0) return ByteArray(0)
            val tudo = saida.toByteArray()
            saida.reset()
            if (limite < tudo.size) {
                saida.write(tudo, limite, tudo.size - limite)
            }
            if (limite == tudo.size) tudo else tudo.copyOf(limite)
        }

    fun limpar() = synchronized(trava) { saida.reset() }
}

/**
 * Filtro leve de silêncio (VAD por RMS) para streaming de ditado ao PC (puro, testável em JVM).
 *
 * - Durante fala (`rms >= limiarRms`): envia o bloco e arma [blocosPosFala] blocos de cauda (~1 s)
 *   para o transcritor fechar a pontuação da frase.
 * - Após os blocos de cauda, em silêncio absoluto: pausa o envio pela rede sem encerrar a gravação
 *   nem a sessão no PC, retomando instantaneamente quando a voz voltar.
 * - Em pausas muito longas (>= [keepaliveSilencioMs]): envia um quadro vazio para renovar
 *   o prazo da sessão no servidor.
 */
class FiltroSilencioDitado(
    private val limiarRms: Double = DitadoRemotoPc.LIMIAR_RMS_FALA_PADRAO,
    private val tamanhoJanelaBytes: Int = DitadoRemotoPc.BYTES_BLOCO_500MS,
    private val blocosPosFala: Int = DitadoRemotoPc.BLOCOS_SILENCIO_POS_FALA,
    private val keepaliveSilencioMs: Long = DitadoRemotoPc.KEEPALIVE_SILENCIO_MS,
) {
    enum class AcaoEnvio {
        ENVIAR,
        ENVIAR_KEEPALIVE,
        PAUSAR,
    }

    data class DecisaoEnvio(
        val acao: AcaoEnvio,
        val dados: ByteArray,
    )

    private var blocosSilencioRestantes: Int = 0
    private var ultimoEnvioMs: Long = 0L

    fun reiniciar(agoraMs: Long) {
        blocosSilencioRestantes = 0
        ultimoEnvioMs = agoraMs
    }

    fun avaliar(bloco: ByteArray, agoraMs: Long): DecisaoEnvio {
        if (bloco.size < 2) return DecisaoEnvio(AcaoEnvio.PAUSAR, ByteArray(0))
        val passo = tamanhoJanelaBytes.coerceAtLeast(2) and 1.inv()
        var teveFala = false
        var silencioNoFim = 0
        var numJanelas = 0
        var pos = 0
        while (pos < bloco.size) {
            val tam = minOf(passo, bloco.size - pos)
            val rms = calcularRmsPcm16(bloco, pos, tam)
            numJanelas++
            if (rms >= limiarRms) {
                teveFala = true
                silencioNoFim = 0
            } else {
                silencioNoFim++
            }
            pos += tam
        }

        if (teveFala) {
            blocosSilencioRestantes = (blocosPosFala - silencioNoFim).coerceAtLeast(0)
            ultimoEnvioMs = agoraMs
            return DecisaoEnvio(AcaoEnvio.ENVIAR, bloco)
        }
        if (blocosSilencioRestantes > 0) {
            blocosSilencioRestantes = (blocosSilencioRestantes - numJanelas).coerceAtLeast(0)
            ultimoEnvioMs = agoraMs
            return DecisaoEnvio(AcaoEnvio.ENVIAR, bloco)
        }
        if (agoraMs - ultimoEnvioMs >= keepaliveSilencioMs) {
            ultimoEnvioMs = agoraMs
            return DecisaoEnvio(AcaoEnvio.ENVIAR_KEEPALIVE, ByteArray(0))
        }
        return DecisaoEnvio(AcaoEnvio.PAUSAR, ByteArray(0))
    }

    /** Avalia o resto pendente no buffer quando o usuário toca em Parar. */
    fun avaliarRestoFinal(resto: ByteArray): ByteArray? {
        val tamanhoPar = resto.size and 1.inv()
        if (tamanhoPar < 2) return null
        if (blocosSilencioRestantes > 0) {
            return if (tamanhoPar == resto.size) resto else resto.copyOf(tamanhoPar)
        }
        val passo = tamanhoJanelaBytes.coerceAtLeast(2) and 1.inv()
        var pos = 0
        while (pos < tamanhoPar) {
            val tam = minOf(passo, tamanhoPar - pos)
            if (calcularRmsPcm16(resto, pos, tam) >= limiarRms) {
                return if (tamanhoPar == resto.size) resto else resto.copyOf(tamanhoPar)
            }
            pos += tam
        }
        return null
    }
}

/**
 * Ditado silencioso via streaming de áudio PCM16 para o motor nativo do PC (Rota 3a).
 *
 * - Captura contínua com `AudioRecord` (zero beep do sistema e pausa infinita).
 * - Envio sequencial em blocos de ~500 ms (acumulando até 256 KiB em backpressure, sem nunca
 *   disparar dois `ditado_audio` concorrentes nem perder palavras).
 * - Se o servidor recusar o início (ex.: `ditado_indisponivel`, `ditado_ocupado`), aciona
 *   [aoFallback] para cair silenciosamente no reconhecedor local do Android.
 */
class DitadoRemotoPc(
    private val repo: CompanionRepository,
    private val aoTerminar: (texto: String, falha: Boolean) -> Unit,
    private val aoFallback: () -> Unit = {},
    private val criarFonteAudio: () -> FonteAudioPcm = { FonteAudioAndroid() },
    private val idioma: String = "pt",
    limiarRms: Double = LIMIAR_RMS_FALA_PADRAO,
    private val tamanhoBlocoBytes: Int = BYTES_BLOCO_500MS,
    private val tetoQuadroBytes: Int = TETO_QUADRO_BYTES,
    blocosPosFala: Int = BLOCOS_SILENCIO_POS_FALA,
    keepaliveSilencioMs: Long = KEEPALIVE_SILENCIO_MS,
    private val tamanhoLeituraBytes: Int = BYTES_LEITURA_100MS,
    private val intervaloVerificacaoMs: Long = 50L,
    private val agoraMs: () -> Long = { System.currentTimeMillis() },
    private val dispatcherIo: CoroutineDispatcher = Dispatchers.IO,
    private val dispatcherCallbacks: CoroutineDispatcher = Dispatchers.Main.immediate,
) : ControladorDitado {

    private val _estado = MutableStateFlow<EstadoDitado>(EstadoDitado.Ocioso)
    override val estado: StateFlow<EstadoDitado> = _estado

    private val filtro =
        FiltroSilencioDitado(
            limiarRms = limiarRms,
            tamanhoJanelaBytes = tamanhoBlocoBytes,
            blocosPosFala = blocosPosFala,
            keepaliveSilencioMs = keepaliveSilencioMs,
        )
    private val buffer = BufferAudioPcm()
    private val geracao = AtomicLong(0L)
    private val pararPedido = AtomicBoolean(false)

    private val escopoSessoes = CoroutineScope(SupervisorJob() + dispatcherIo)
    private val escopoLimpeza = CoroutineScope(SupervisorJob() + dispatcherIo)

    @Volatile private var fonteAtual: FonteAudioPcm? = null
    @Volatile private var jobSessao: Job? = null
    private val travaSessao = Any()
    private val sessaoAtualId = AtomicReference<String?>(null)
    @Volatile private var ultimoTexto: String = ""

    private fun ativa(daGeracao: Long): Boolean = geracao.get() == daGeracao

    override fun iniciar(): Boolean {
        if (!escopoSessoes.isActive || !repo.suportaDitadoNativoPc.value) return false
        cancelar()
        val fonte = criarFonteAudio()
        if (!fonte.iniciar()) {
            runCatching { fonte.liberar() }
            return false
        }

        val daGeracao = geracao.incrementAndGet()
        fonteAtual = fonte
        ultimoTexto = ""
        pararPedido.set(false)
        buffer.limpar()
        filtro.reiniciar(agoraMs())
        _estado.value = EstadoDitado.Ouvindo(parcial = "", origem = OrigemDitado.PC)

        val capturaAssumiuFonte = AtomicBoolean(false)
        jobSessao =
            escopoSessoes.launch {
                executarSessao(daGeracao, fonte, capturaAssumiuFonte)
            }.also { sessao ->
                sessao.invokeOnCompletion {
                    // Uma sessão cancelada antes de começar ainda tem um gravador aberto.
                    if (!capturaAssumiuFonte.get()) {
                        runCatching { fonte.parar() }
                        runCatching { fonte.liberar() }
                    }
                }
            }
        return true
    }

    override fun encerrar() {
        if (_estado.value !is EstadoDitado.Ouvindo) return
        pararPedido.set(true)
        fonteAtual?.parar()
    }

    override fun consumirEEncerrar(): String {
        val ouvido = ultimoTexto.trim()
        cancelar()
        return ouvido
    }

    override fun cancelar() {
        cancelarInterno()?.let { cancelarNoPcBestEffort(it) }
    }

    override fun liberar() {
        if (!escopoSessoes.isActive) return
        val sessaoParaCancelar = cancelarInterno()
        escopoSessoes.cancel()
        if (sessaoParaCancelar != null) {
            cancelarNoPcBestEffort(sessaoParaCancelar, encerrarEscopo = true)
        } else {
            escopoLimpeza.cancel()
        }
    }

    private fun cancelarInterno(): String? {
        val sessaoParaCancelar =
            synchronized(travaSessao) {
                geracao.incrementAndGet()
                sessaoAtualId.getAndSet(null)
            }
        pararPedido.set(true)
        val fonte = fonteAtual
        fonteAtual = null
        runCatching { fonte?.parar() }
        jobSessao?.cancel()
        jobSessao = null
        buffer.limpar()
        ultimoTexto = ""
        _estado.value = EstadoDitado.Ocioso
        return sessaoParaCancelar
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    private fun cancelarNoPcBestEffort(sessaoId: String, encerrarEscopo: Boolean = false) {
        if (!escopoLimpeza.isActive) return
        // A limpeza já agendada precisa rodar mesmo se o controlador for liberado em seguida.
        escopoLimpeza.launch(start = CoroutineStart.ATOMIC) {
            try {
                withContext(NonCancellable) {
                    withTimeoutOrNull(2_000L) {
                        runCatching { repo.cancelarDitadoPc(sessaoId) }
                    }
                }
            } finally {
                if (encerrarEscopo) escopoLimpeza.cancel()
            }
        }
    }

    @OptIn(ExperimentalCoroutinesApi::class)
    private suspend fun executarSessao(
        daGeracao: Long,
        fonte: FonteAudioPcm,
        capturaAssumiuFonte: AtomicBoolean,
    ) = coroutineScope {
        val jobCaptura =
            // Mesmo se cancelada antes de rodar, a captura precisa entrar no finally.
            launch(start = CoroutineStart.ATOMIC) {
                capturaAssumiuFonte.set(true)
                try {
                    val scratch = ByteArray(tamanhoLeituraBytes.coerceAtLeast(2) and 1.inv())
                    while (isActive && ativa(daGeracao) && !pararPedido.get()) {
                        val lidos = fonte.ler(scratch)
                        if (!ativa(daGeracao)) break
                        if (lidos > 0) {
                            buffer.escrever(scratch, lidos)
                        } else if (lidos < 0) {
                            break
                        } else {
                            delay(10L)
                        }
                    }
                } finally {
                    runCatching { fonte.parar() }
                    runCatching { fonte.liberar() }
                }
            }

        suspend fun cancelarCaptura() {
            runCatching { fonte.parar() }
            withContext(NonCancellable) { jobCaptura.cancelAndJoin() }
        }

        var sessaoId: String? = null
        try {
            val inicio = repo.iniciarDitadoPc(idioma)
            if (inicio.isFailure) {
                cancelarCaptura()
                if (!ativa(daGeracao)) return@coroutineScope
                limparEstadoAtual(daGeracao)
                if (pararPedido.get()) {
                    notificarTermino("", falha = false)
                } else {
                    notificarFallback()
                }
                return@coroutineScope
            }

            sessaoId = inicio.getOrThrow().sessaoId
            val registrada =
                synchronized(travaSessao) {
                    if (!ativa(daGeracao)) {
                        false
                    } else {
                        sessaoAtualId.set(sessaoId)
                        true
                    }
                }
            if (!registrada) {
                cancelarCaptura()
                cancelarNoPcBestEffort(sessaoId)
                return@coroutineScope
            }
            var seq = 0L

            while (ativa(daGeracao) && !pararPedido.get()) {
                if (buffer.tamanho() >= tamanhoBlocoBytes) {
                    val bloco = buffer.drenarAte(tetoQuadroBytes)
                    val decisao = filtro.avaliar(bloco, agoraMs())
                    if (decisao.acao != FiltroSilencioDitado.AcaoEnvio.PAUSAR) {
                        val resp = repo.enviarAudioDitadoPc(sessaoId, seq++, decisao.dados)
                        if (!ativa(daGeracao)) {
                            cancelarSessaoRegistrada(sessaoId)
                            return@coroutineScope
                        }
                        if (resp.isFailure) {
                            cancelarCaptura()
                            val preservado = ultimoTexto.trim()
                            limparEstadoAtual(daGeracao)
                            cancelarSessaoRegistrada(sessaoId)
                            notificarTermino(preservado, falha = preservado.isBlank())
                            return@coroutineScope
                        }
                        atualizarParcial(daGeracao, resp.getOrThrow())
                    }
                } else {
                    if (!jobCaptura.isActive) break
                    delay(intervaloVerificacaoMs)
                }
            }

            // Encerramento solicitado (Parar) ou fim natural da fonte de áudio.
            runCatching { fonte.parar() }
            jobCaptura.join()

            if (!ativa(daGeracao)) {
                cancelarSessaoRegistrada(sessaoId)
                return@coroutineScope
            }

            // Drena eventual resto de áudio capturado antes do finalizar.
            while (buffer.tamanho() >= 2 && ativa(daGeracao)) {
                val resto = buffer.drenarAte(tetoQuadroBytes)
                val payload = filtro.avaliarRestoFinal(resto) ?: continue
                val resp = repo.enviarAudioDitadoPc(sessaoId, seq++, payload)
                if (resp.isSuccess) {
                    atualizarParcial(daGeracao, resp.getOrThrow())
                }
            }

            if (!ativa(daGeracao)) {
                cancelarSessaoRegistrada(sessaoId)
                return@coroutineScope
            }

            val fim = repo.finalizarDitadoPc(sessaoId)
            sessaoAtualId.compareAndSet(sessaoId, null)
            if (!ativa(daGeracao)) return@coroutineScope

            val textoFinal = fim.getOrNull()?.trim().orEmpty().ifEmpty { ultimoTexto.trim() }
            val falha = fim.isFailure && textoFinal.isBlank()
            limparEstadoAtual(daGeracao)
            notificarTermino(textoFinal, falha)
        } catch (e: CancellationException) {
            cancelarCaptura()
            sessaoId?.let { cancelarSessaoRegistrada(it) }
            throw e
        } catch (_: Exception) {
            cancelarCaptura()
            sessaoId?.let { cancelarSessaoRegistrada(it) }
            if (ativa(daGeracao)) {
                val preservado = ultimoTexto.trim()
                limparEstadoAtual(daGeracao)
                notificarTermino(preservado, falha = preservado.isBlank())
            }
        } finally {
            runCatching { fonte.parar() }
        }
    }

    private fun cancelarSessaoRegistrada(sessaoId: String) {
        if (sessaoAtualId.compareAndSet(sessaoId, null)) cancelarNoPcBestEffort(sessaoId)
    }

    private suspend fun atualizarParcial(daGeracao: Long, textoRecebido: String) {
        val limpo = textoRecebido.trim()
        if (limpo.isEmpty()) return
        ultimoTexto = limpo
        if (ativa(daGeracao)) {
            withContext(dispatcherCallbacks) {
                if (ativa(daGeracao)) {
                    _estado.value = EstadoDitado.Ouvindo(parcial = limpo, origem = OrigemDitado.PC)
                }
            }
        }
    }

    private fun limparEstadoAtual(daGeracao: Long) {
        if (!ativa(daGeracao)) return
        fonteAtual = null
        buffer.limpar()
        ultimoTexto = ""
        _estado.value = EstadoDitado.Ocioso
    }

    private suspend fun notificarTermino(texto: String, falha: Boolean) {
        withContext(dispatcherCallbacks) {
            aoTerminar(texto, falha)
        }
    }

    private suspend fun notificarFallback() {
        withContext(dispatcherCallbacks) {
            aoFallback()
        }
    }

    companion object {
        const val TAXA_AMOSTRAGEM_HZ = 16_000
        const val BYTES_BLOCO_500MS = 16_000 // 16 kHz * 2 bytes * 0,5 s
        const val BYTES_LEITURA_100MS = 3_200 // 16 kHz * 2 bytes * 0,1 s
        const val TETO_QUADRO_BYTES = 256 * 1024 // 256 KiB por quadro ditado_audio
        const val CAPACIDADE_MAXIMA_BUFFER_BYTES = 2 * 1024 * 1024 // teto defensivo (~64 s)
        const val BLOCOS_SILENCIO_POS_FALA = 2 // ~1 s após parar de falar
        const val KEEPALIVE_SILENCIO_MS = 60_000L
        const val LIMIAR_RMS_FALA_PADRAO = 250.0
    }
}
