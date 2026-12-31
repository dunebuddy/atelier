package br.com.atelier.companion

import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.data.PreviewCompanionRepository
import br.com.atelier.companion.model.ErroDitadoPc
import br.com.atelier.companion.model.SessaoDitadoPc
import br.com.atelier.companion.platform.voice.ControladorDitado
import br.com.atelier.companion.platform.voice.DitadoHibrido
import br.com.atelier.companion.platform.voice.DitadoRemotoPc
import br.com.atelier.companion.platform.voice.EstadoDitado
import br.com.atelier.companion.platform.voice.FiltroSilencioDitado
import br.com.atelier.companion.platform.voice.FiltroSilencioDitado.AcaoEnvio
import br.com.atelier.companion.platform.voice.FonteAudioPcm
import br.com.atelier.companion.platform.voice.OrigemDitado
import br.com.atelier.companion.platform.voice.calcularRmsPcm16
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Testes da lógica de streaming/VAD/bufferização de [DitadoRemotoPc] e fallback de [DitadoHibrido]. */
class DitadoRemotoPcTest {

    private fun blocoPcm(tamanhoBytes: Int, amplitude: Short): ByteArray {
        val out = ByteArray(tamanhoBytes)
        val lo = (amplitude.toInt() and 0xFF).toByte()
        val hi = ((amplitude.toInt() ushr 8) and 0xFF).toByte()
        var i = 0
        while (i + 1 < tamanhoBytes) {
            out[i] = lo
            out[i + 1] = hi
            i += 2
        }
        return out
    }

    @Test
    fun `calcularRmsPcm16 retorna zero em silencio e amplitude exata em onda constante`() {
        assertEquals(0.0, calcularRmsPcm16(blocoPcm(1000, 0)), 0.001)
        assertEquals(1500.0, calcularRmsPcm16(blocoPcm(1000, 1500)), 0.001)
        assertEquals(1500.0, calcularRmsPcm16(blocoPcm(1000, (-1500).toShort())), 0.001)
    }

    @Test
    fun `filtro de silencio envia fala 2 blocos pos-fala pausa em silencio longo e manda keepalive em 60s`() {
        val filtro =
            FiltroSilencioDitado(
                limiarRms = 250.0,
                tamanhoJanelaBytes = 16_000,
                blocosPosFala = 2,
                keepaliveSilencioMs = 60_000L,
            )
        filtro.reiniciar(agoraMs = 0L)

        val fala = blocoPcm(16_000, 2_000)
        val silencio = blocoPcm(16_000, 20)

        // 1. Fala -> envia
        assertEquals(AcaoEnvio.ENVIAR, filtro.avaliar(fala, 500L).acao)
        // 2. Dois blocos de silêncio pós-fala (~1 s) -> envia ambos para fechar pontuação
        assertEquals(AcaoEnvio.ENVIAR, filtro.avaliar(silencio, 1_000L).acao)
        assertEquals(AcaoEnvio.ENVIAR, filtro.avaliar(silencio, 1_500L).acao)
        // 3. Silêncio contínuo (pensando) -> pausa envio pela rede
        assertEquals(AcaoEnvio.PAUSAR, filtro.avaliar(silencio, 2_000L).acao)
        assertEquals(AcaoEnvio.PAUSAR, filtro.avaliar(silencio, 30_000L).acao)
        assertEquals(AcaoEnvio.PAUSAR, filtro.avaliar(silencio, 61_000L).acao)
        // 4. Passaram 60 s desde o último envio (1_500 -> 61_500): 1 quadro vazio de keepalive
        val ka = filtro.avaliar(silencio, 61_500L)
        assertEquals(AcaoEnvio.ENVIAR_KEEPALIVE, ka.acao)
        assertEquals(0, ka.dados.size)
        // 5. Segue em silêncio: pausa de novo
        assertEquals(AcaoEnvio.PAUSAR, filtro.avaliar(silencio, 62_000L).acao)
        // 6. Voz volta: retoma envio instantaneamente e rearma os 2 blocos pós-fala
        assertEquals(AcaoEnvio.ENVIAR, filtro.avaliar(fala, 62_500L).acao)
        assertEquals(AcaoEnvio.ENVIAR, filtro.avaliar(silencio, 63_000L).acao)
        assertEquals(AcaoEnvio.ENVIAR, filtro.avaliar(silencio, 63_500L).acao)
        assertEquals(AcaoEnvio.PAUSAR, filtro.avaliar(silencio, 64_000L).acao)
    }

    @Test
    fun `encerrar desbloqueia a leitura e libera a fonte antes de finalizar no PC`() {
        val leituraIniciada = CountDownLatch(1)
        val parada = CountDownLatch(1)
        val permitirRetorno = CountDownLatch(1)
        val eventos = CopyOnWriteArrayList<String>()
        val fonte = object : FonteAudioPcm {
            override fun iniciar() = true

            override fun ler(destino: ByteArray): Int {
                leituraIniciada.countDown()
                check(parada.await(3, TimeUnit.SECONDS))
                check(permitirRetorno.await(3, TimeUnit.SECONDS))
                eventos += "leitura retornou"
                return -1
            }

            override fun parar() {
                parada.countDown()
            }

            override fun liberar() {
                eventos += "fonte liberada"
            }
        }
        val repo = RepoDitadoFalso()
        val terminou = CountDownLatch(1)
        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { _, _ -> terminou.countDown() },
                criarFonteAudio = { fonte },
                dispatcherCallbacks = Dispatchers.Unconfined,
            )

        try {
            assertTrue(ditado.iniciar())
            assertTrue(leituraIniciada.await(2, TimeUnit.SECONDS))
            ditado.encerrar()
            assertTrue(parada.await(2, TimeUnit.SECONDS))
            assertTrue(eventos.isEmpty())
            assertEquals(0, repo.finalizacoes.get())

            permitirRetorno.countDown()
            assertTrue(terminou.await(3, TimeUnit.SECONDS))
            assertEquals(listOf("leitura retornou", "fonte liberada"), eventos.toList())
            assertEquals(1, repo.finalizacoes.get())
        } finally {
            permitirRetorno.countDown()
            ditado.liberar()
        }
    }

    @Test
    fun `cancelar antes de executar a sessao libera a fonte aberta`() {
        val tarefas = ArrayDeque<Runnable>()
        val dispatcher = object : CoroutineDispatcher() {
            override fun dispatch(context: CoroutineContext, block: Runnable) {
                tarefas.addLast(block)
            }
        }
        val fonte = FonteAudioFilaFalsa()
        val ditado =
            DitadoRemotoPc(
                repo = RepoDitadoFalso(),
                aoTerminar = { _, _ -> },
                criarFonteAudio = { fonte },
                dispatcherIo = dispatcher,
            )

        try {
            assertTrue(ditado.iniciar())
            assertEquals(0, fonte.liberacoes.get())
            ditado.cancelar()
            while (tarefas.isNotEmpty()) tarefas.removeFirst().run()

            assertTrue(fonte.parado.get())
            assertEquals(1, fonte.liberacoes.get())
        } finally {
            ditado.liberar()
        }
    }

    @Test
    fun `keepalive envia PCM vazio e codifica como Base64 vazio`() {
        val relogio = AtomicLong(0L)
        val fonte = FonteAudioFilaFalsa()
        val repo = RepoDitadoFalso()
        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { _, _ -> },
                criarFonteAudio = { fonte },
                agoraMs = relogio::get,
                tamanhoBlocoBytes = 1_600,
                tamanhoLeituraBytes = 1_600,
                dispatcherCallbacks = Dispatchers.Unconfined,
            )

        try {
            assertTrue(ditado.iniciar())
            relogio.set(60_000L)
            fonte.enfileirar(blocoPcm(1_600, 0))
            assertTrue(repo.aguardarEnvios(1))
            val (seq, pcm16) = repo.enviosAudio.single()
            assertEquals(0L, seq)
            assertTrue(pcm16.isEmpty())
            assertEquals("", Base64.getEncoder().encodeToString(pcm16))
        } finally {
            ditado.liberar()
        }
    }

    @Test
    fun `liberar cancela o escopo de limpeza depois de cancelar no PC`() {
        val permitirCancelamento = CompletableDeferred<Unit>()
        val repo = RepoDitadoFalso(aoCancelar = { permitirCancelamento.await() })
        val fonte = FonteAudioFilaFalsa()
        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { _, _ -> },
                criarFonteAudio = { fonte },
                dispatcherCallbacks = Dispatchers.Unconfined,
            )
        val limpeza = obterJobLimpeza(ditado)

        try {
            assertTrue(ditado.iniciar())
            repeat(5) { fonte.enfileirar(blocoPcm(DitadoRemotoPc.BYTES_LEITURA_100MS, 3_000)) }
            assertTrue(repo.aguardarEnvios(1))
            ditado.liberar()
            assertTrue(repo.aguardarCancelamento())
            assertTrue(limpeza.isActive)

            permitirCancelamento.complete(Unit)
            runBlocking { withTimeout(3_000L) { limpeza.join() } }
            assertTrue(limpeza.isCancelled)
            assertEquals(1, repo.cancelamentos.get())
        } finally {
            permitirCancelamento.complete(Unit)
            ditado.liberar()
        }
    }

    @Test
    fun `liberar sem sessao remota cancela o escopo de limpeza imediatamente`() {
        val ditado = DitadoRemotoPc(repo = RepoDitadoFalso(), aoTerminar = { _, _ -> })
        val limpeza = obterJobLimpeza(ditado)

        ditado.liberar()

        assertTrue(limpeza.isCancelled)
        assertTrue(limpeza.isCompleted)
    }

    private fun obterJobLimpeza(ditado: DitadoRemotoPc): Job {
        val campo = DitadoRemotoPc::class.java.getDeclaredField("escopoLimpeza")
        campo.isAccessible = true
        return checkNotNull((campo.get(ditado) as CoroutineScope).coroutineContext[Job])
    }

    @Test
    fun `streaming completo fala pausa longa volta da fala e finalizar com texto completo`() {
        val relogio = AtomicLong(0L)
        val fonte = FonteAudioFilaFalsa()
        val repo = RepoDitadoFalso()
        val concluido = CountDownLatch(1)
        var textoFinal = ""
        var falhou = true

        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { txt, f ->
                    textoFinal = txt
                    falhou = f
                    concluido.countDown()
                },
                criarFonteAudio = { fonte },
                tamanhoBlocoBytes = 1_600,
                tamanhoLeituraBytes = 1_600,
                intervaloVerificacaoMs = 5L,
                agoraMs = { relogio.addAndGet(500L) },
                dispatcherIo = Dispatchers.IO,
                dispatcherCallbacks = Dispatchers.Unconfined,
            )

        try {
            assertTrue(ditado.iniciar())
            assertTrue(repo.aguardarInicio())

            val fala = blocoPcm(1_600, 3_000)
            val silencio = blocoPcm(1_600, 10)

            // 1 bloco de fala + 2 blocos pós-fala = 3 envios.
            fonte.enfileirar(fala)
            assertTrue(repo.aguardarEnvios(1))
            fonte.enfileirar(silencio)
            assertTrue(repo.aguardarEnvios(2))
            fonte.enfileirar(silencio)
            assertTrue(repo.aguardarEnvios(3))

            // 5 blocos de silêncio prolongado: NÃO devem ser enviados pela rede!
            repeat(5) { fonte.enfileirar(silencio) }
            Thread.sleep(80)
            assertEquals(3, repo.enviosAudio.size)
            assertTrue(ditado.estado.value is EstadoDitado.Ouvindo)
            assertEquals(OrigemDitado.PC, (ditado.estado.value as EstadoDitado.Ouvindo).origem)

            // Volta da fala: retoma imediatamente (envio #4)!
            fonte.enfileirar(fala)
            assertTrue(repo.aguardarEnvios(4))
            assertEquals("parcial-4", (ditado.estado.value as EstadoDitado.Ouvindo).parcial)

            // Parar: finaliza a sessão e entrega o texto final completo.
            ditado.encerrar()
            assertTrue(concluido.await(3, TimeUnit.SECONDS))
            assertFalse(falhou)
            assertEquals("Texto final completo com pontuação.", textoFinal)
            assertEquals(EstadoDitado.Ocioso, ditado.estado.value)
            assertEquals(listOf(0L, 1L, 2L, 3L), repo.enviosAudio.map { it.first })
            assertEquals(1, repo.finalizacoes.get())
        } finally {
            ditado.liberar()
        }
    }

    @Test
    fun `backpressure nunca dispara dois ditado_audio concorrentes e respeita teto de 256 KiB`() {
        val fonte = FonteAudioFilaFalsa()
        val repo = RepoDitadoFalso(atrasoAudioMs = 60L)
        val concluido = CountDownLatch(1)

        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { _, _ -> concluido.countDown() },
                criarFonteAudio = { fonte },
                tamanhoBlocoBytes = 1_600,
                tetoQuadroBytes = 4_800,
                tamanhoLeituraBytes = 1_600,
                intervaloVerificacaoMs = 5L,
                dispatcherIo = Dispatchers.IO,
                dispatcherCallbacks = Dispatchers.Unconfined,
            )

        try {
            assertTrue(ditado.iniciar())
            assertTrue(repo.aguardarInicio())

            // Empilha 6 blocos rapidamente enquanto o PC está lento no primeiro quadro.
            val fala = blocoPcm(1_600, 3_000)
            repeat(6) { fonte.enfileirar(fala) }

            // Espera o dreno completo e encerra.
            Thread.sleep(300)
            ditado.encerrar()
            assertTrue(concluido.await(3, TimeUnit.SECONDS))

            // Nunca houve 2 chamadas concorrentes a enviarAudioDitadoPc.
            assertEquals(1, repo.maxConcorrenciaAudio.get())
            // Nenhum quadro excedeu o teto configurado (4_800 bytes).
            assertTrue(repo.enviosAudio.all { it.second.size <= 4_800 })
            // Total de bytes enviados == todos os 6 blocos (zero palavra perdida!).
            assertEquals(6 * 1_600, repo.enviosAudio.sumOf { it.second.size })
        } finally {
            ditado.liberar()
        }
    }

    @Test
    fun `cancelar para captura e dispara cancelarDitadoPc`() {
        val fonte = FonteAudioFilaFalsa()
        val repo = RepoDitadoFalso()
        var terminou = false

        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { _, _ -> terminou = true },
                criarFonteAudio = { fonte },
                tamanhoBlocoBytes = 1_600,
                tamanhoLeituraBytes = 1_600,
                intervaloVerificacaoMs = 5L,
                dispatcherIo = Dispatchers.IO,
                dispatcherCallbacks = Dispatchers.Unconfined,
            )

        try {
            assertTrue(ditado.iniciar())
            assertTrue(repo.aguardarInicio())
            ditado.cancelar()
            assertTrue(repo.aguardarCancelamento())
            assertTrue(fonte.parado.get())
            assertFalse(terminou)
            assertEquals(EstadoDitado.Ocioso, ditado.estado.value)
        } finally {
            ditado.liberar()
        }
    }

    @Test
    fun `consumirEEncerrar devolve parcial imediatamente e cancela no PC sem duplicar`() {
        val fonte = FonteAudioFilaFalsa()
        val repo = RepoDitadoFalso()
        var chamouAoTerminar = false

        val ditado =
            DitadoRemotoPc(
                repo = repo,
                aoTerminar = { _, _ -> chamouAoTerminar = true },
                criarFonteAudio = { fonte },
                tamanhoBlocoBytes = 1_600,
                tamanhoLeituraBytes = 1_600,
                intervaloVerificacaoMs = 5L,
                dispatcherIo = Dispatchers.IO,
                dispatcherCallbacks = Dispatchers.Unconfined,
            )

        try {
            assertTrue(ditado.iniciar())
            assertTrue(repo.aguardarInicio())
            fonte.enfileirar(blocoPcm(1_600, 3_000))
            assertTrue(repo.aguardarEnvios(1))
            // Aguarda parcial refletir no estado.
            val prazo = System.currentTimeMillis() + 1_000L
            while ((ditado.estado.value as? EstadoDitado.Ouvindo)?.parcial.isNullOrEmpty() &&
                System.currentTimeMillis() < prazo
            ) {
                Thread.sleep(5)
            }

            val consumido = ditado.consumirEEncerrar()
            assertEquals("parcial-1", consumido)
            assertTrue(repo.aguardarCancelamento())
            assertFalse(chamouAoTerminar)
            assertEquals(EstadoDitado.Ocioso, ditado.estado.value)
        } finally {
            ditado.liberar()
        }
    }

    @Test
    fun `DitadoHibrido faz fallback automatico para Android quando PC retorna ditado_indisponivel`() {
        val fonte = FonteAudioFilaFalsa()
        val repo =
            RepoDitadoFalso(
                erroIniciar = ErroDitadoPc("ditado_indisponivel", "Modelo não disponível."),
            )
        val localIniciou = CountDownLatch(1)
        val local = ControladorLocalFalso(aoIniciar = { localIniciou.countDown() })
        var resultadoFinal: Pair<String, Boolean>? = null

        val hibrido =
            DitadoHibrido(
                suportaPc = { repo.suportaDitadoNativoPc.value },
                criarRemoto = { fim, fallback ->
                    DitadoRemotoPc(
                        repo = repo,
                        aoTerminar = fim,
                        aoFallback = fallback,
                        criarFonteAudio = { fonte },
                        dispatcherIo = Dispatchers.IO,
                        dispatcherCallbacks = Dispatchers.Unconfined,
                    )
                },
                criarLocal = { fim -> local.also { it.aoTerminar = fim } },
                aoTerminar = { txt, f -> resultadoFinal = txt to f },
                dispatcherEstado = Dispatchers.Unconfined,
            )

        try {
            assertTrue(hibrido.iniciar())
            assertTrue(localIniciou.await(2, TimeUnit.SECONDS))
            assertTrue(fonte.parado.get())
            assertEquals(EstadoDitado.Ouvindo("", OrigemDitado.ANDROID), hibrido.estado.value)

            local.simularFim("texto via android", falha = false)
            assertEquals("texto via android" to false, resultadoFinal)
            assertEquals(EstadoDitado.Ocioso, hibrido.estado.value)
        } finally {
            hibrido.liberar()
        }
    }

    @Test
    fun `DitadoHibrido vai direto para Android quando suportaDitadoNativoPc for falso`() {
        val repo = RepoDitadoFalso(suportaPc = false)
        var remotoCriadoEIniciado = false
        val local = ControladorLocalFalso()

        val hibrido =
            DitadoHibrido(
                suportaPc = { repo.suportaDitadoNativoPc.value },
                criarRemoto = { _, _ ->
                    ControladorLocalFalso(
                        origem = OrigemDitado.PC,
                        aoIniciar = { remotoCriadoEIniciado = true },
                    )
                },
                criarLocal = { fim -> local.also { it.aoTerminar = fim } },
                aoTerminar = { _, _ -> },
                dispatcherEstado = Dispatchers.Unconfined,
            )

        try {
            assertTrue(hibrido.iniciar())
            assertFalse(remotoCriadoEIniciado)
            assertEquals(1, local.inicios)
            assertEquals(EstadoDitado.Ouvindo("", OrigemDitado.ANDROID), hibrido.estado.value)
        } finally {
            hibrido.liberar()
        }
    }

    @Test
    fun `filtro avaliarRestoFinal envia resto com fala e ignora resto de silencio puro`() {
        val filtro = FiltroSilencioDitado(limiarRms = 250.0, tamanhoJanelaBytes = 1_600)
        filtro.reiniciar(0L)
        assertNull(filtro.avaliarRestoFinal(blocoPcm(800, 5)))
        assertNotNull(filtro.avaliarRestoFinal(blocoPcm(800, 2_000)))
    }

    private class FonteAudioFilaFalsa : FonteAudioPcm {
        private val fila = LinkedBlockingQueue<ByteArray>()
        val parado = AtomicBoolean(false)
        val liberacoes = AtomicInteger(0)

        fun enfileirar(bloco: ByteArray) {
            fila.offer(bloco)
        }

        override fun iniciar(): Boolean {
            parado.set(false)
            return true
        }

        override fun ler(destino: ByteArray): Int {
            if (parado.get()) return -1
            val proximo = fila.poll(15, TimeUnit.MILLISECONDS) ?: return 0
            val tam = minOf(destino.size, proximo.size)
            System.arraycopy(proximo, 0, destino, 0, tam)
            return tam
        }

        override fun parar() {
            parado.set(true)
        }

        override fun liberar() {
            liberacoes.incrementAndGet()
        }
    }

    private class RepoDitadoFalso(
        suportaPc: Boolean = true,
        private val erroIniciar: ErroDitadoPc? = null,
        private val atrasoAudioMs: Long = 0L,
        private val aoCancelar: suspend () -> Unit = {},
    ) : CompanionRepository by PreviewCompanionRepository() {
        override val suportaDitadoNativoPc: StateFlow<Boolean> = MutableStateFlow(suportaPc)
        private val inicioLatch = CountDownLatch(1)
        private val cancelamentoLatch = CountDownLatch(1)
        val enviosAudio = CopyOnWriteArrayList<Pair<Long, ByteArray>>()
        val finalizacoes = AtomicInteger(0)
        val cancelamentos = AtomicInteger(0)
        private val emVooAudio = AtomicInteger(0)
        val maxConcorrenciaAudio = AtomicInteger(0)

        fun aguardarInicio(): Boolean = inicioLatch.await(2, TimeUnit.SECONDS)

        fun aguardarCancelamento(): Boolean = cancelamentoLatch.await(2, TimeUnit.SECONDS)

        fun aguardarEnvios(minimo: Int, timeoutMs: Long = 2_000L): Boolean {
            val limite = System.currentTimeMillis() + timeoutMs
            while (enviosAudio.size < minimo && System.currentTimeMillis() < limite) {
                Thread.sleep(5)
            }
            return enviosAudio.size >= minimo
        }

        override suspend fun iniciarDitadoPc(idioma: String): Result<SessaoDitadoPc> {
            inicioLatch.countDown()
            erroIniciar?.let { return Result.failure(it) }
            return Result.success(SessaoDitadoPc("sessao-teste-1234", "cohere"))
        }

        override suspend fun enviarAudioDitadoPc(
            sessaoId: String,
            seq: Long,
            pcm16: ByteArray,
        ): Result<String> {
            val atual = emVooAudio.incrementAndGet()
            maxConcorrenciaAudio.accumulateAndGet(atual, ::maxOf)
            try {
                if (atrasoAudioMs > 0L) delay(atrasoAudioMs)
                enviosAudio += seq to pcm16.copyOf()
                return Result.success("parcial-${enviosAudio.size}")
            } finally {
                emVooAudio.decrementAndGet()
            }
        }

        override suspend fun finalizarDitadoPc(sessaoId: String): Result<String> {
            finalizacoes.incrementAndGet()
            return Result.success("Texto final completo com pontuação.")
        }

        override suspend fun cancelarDitadoPc(sessaoId: String) {
            cancelamentos.incrementAndGet()
            cancelamentoLatch.countDown()
            aoCancelar()
        }
    }

    private class ControladorLocalFalso(
        private val origem: OrigemDitado = OrigemDitado.ANDROID,
        private val aoIniciar: () -> Unit = {},
    ) : ControladorDitado {
        private val _estado = MutableStateFlow<EstadoDitado>(EstadoDitado.Ocioso)
        override val estado: StateFlow<EstadoDitado> = _estado
        var aoTerminar: (String, Boolean) -> Unit = { _, _ -> }
        var inicios = 0

        override fun iniciar(): Boolean {
            inicios++
            _estado.value = EstadoDitado.Ouvindo("", origem)
            aoIniciar()
            return true
        }

        fun simularFim(texto: String, falha: Boolean) {
            _estado.value = EstadoDitado.Ocioso
            aoTerminar(texto, falha)
        }

        override fun encerrar() {
            simularFim("", false)
        }

        override fun consumirEEncerrar(): String {
            val p = (_estado.value as? EstadoDitado.Ouvindo)?.parcial.orEmpty()
            _estado.value = EstadoDitado.Ocioso
            return p
        }

        override fun cancelar() {
            _estado.value = EstadoDitado.Ocioso
        }

        override fun liberar() = cancelar()
    }
}
