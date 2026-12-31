package br.com.atelier.companion

import br.com.atelier.companion.data.PreviewCompanionRepository
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.ErroDitadoPc
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Testes do contrato JSON dos 8 quadros `ditado_*` e do fluxo RPC no [RpcCompanionRepository]. */
class DitadoPcProtocoloTest {

    @Test
    fun `round-trip e campos JSON exatos dos 8 quadros de ditado`() {
        val pcmB64 = Base64.getEncoder().encodeToString(byteArrayOf(0x01, 0x02, 0x7F, 0x00))
        val sessao = "0123456789abcdef0123456789abcdef"

        val quadros =
            listOf<QuadroRpc>(
                QuadroRpc.DitadoIniciarReq("req-1", idioma = "pt"),
                QuadroRpc.DitadoIniciarResp(
                    requestUuid = "req-1",
                    ok = true,
                    sessaoId = sessao,
                    motor = "cohere-transcribe",
                ),
                QuadroRpc.DitadoIniciarResp(
                    requestUuid = "req-1b",
                    ok = false,
                    erro = "Motor ocupado",
                    codigo = "ditado_ocupado",
                ),
                QuadroRpc.DitadoAudioReq("req-2", sessao, seq = 3L, pcm16B64 = pcmB64),
                QuadroRpc.DitadoAudioResp(
                    requestUuid = "req-2",
                    ok = true,
                    sessaoId = sessao,
                    seq = 3L,
                    texto = "olá mundo",
                    motor = "cohere-transcribe",
                ),
                QuadroRpc.DitadoFinalizarReq("req-3", sessao),
                QuadroRpc.DitadoFinalizarResp(
                    requestUuid = "req-3",
                    ok = true,
                    sessaoId = sessao,
                    texto = "Olá mundo.",
                ),
                QuadroRpc.DitadoCancelarReq("req-4", sessao),
                QuadroRpc.DitadoCancelarResp(requestUuid = "req-4", ok = true),
            )

        for (q in quadros) {
            val json = CodecQuadrosRpc.serializar(q)
            val lido = CodecQuadrosRpc.desserializar(json)
            assertEquals("round-trip falhou para ${q.tipo}", q, lido)
        }

        // Conferência explícita das chaves JSON no fio.
        val iniciarJson = JSONObject(CodecQuadrosRpc.serializar(QuadroRpc.DitadoIniciarReq("u1", "pt")))
        assertEquals("ditado_iniciar", iniciarJson.getString("tipo"))
        assertEquals("u1", iniciarJson.getString("request_uuid"))
        assertEquals("pt", iniciarJson.getString("idioma"))

        val audioJson = JSONObject(CodecQuadrosRpc.serializar(QuadroRpc.DitadoAudioReq("u2", sessao, 7L, pcmB64)))
        assertEquals("ditado_audio", audioJson.getString("tipo"))
        assertEquals("u2", audioJson.getString("request_uuid"))
        assertEquals(sessao, audioJson.getString("sessao_id"))
        assertEquals(7L, audioJson.getLong("seq"))
        assertEquals(pcmB64, audioJson.getString("pcm16_b64"))

        val finJson = JSONObject(CodecQuadrosRpc.serializar(QuadroRpc.DitadoFinalizarReq("u3", sessao)))
        assertEquals("ditado_finalizar", finJson.getString("tipo"))
        assertEquals("u3", finJson.getString("request_uuid"))
        assertEquals(sessao, finJson.getString("sessao_id"))

        val cancJson = JSONObject(CodecQuadrosRpc.serializar(QuadroRpc.DitadoCancelarReq("u4", sessao)))
        assertEquals("ditado_cancelar", cancJson.getString("tipo"))
        assertEquals("u4", cancJson.getString("request_uuid"))
        assertEquals(sessao, cancJson.getString("sessao_id"))
    }

    @Test
    fun `preview repository anuncia suportaDitadoNativoPc falso`() {
        val preview = PreviewCompanionRepository()
        assertFalse(preview.suportaDitadoNativoPc.value)
    }

    @Test
    fun `suportaDitadoNativoPc preserva suporte conhecido enquanto a sessao reconecta`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val ponte = PonteDitadoFalsa(capacidades = listOf("companion_ditado_nativo"))
        val repo = RpcCompanionRepository(ponte, escopo, workspaceId = "ws-1", deviceId = "cel-1", timeoutMs = 1_000L)
        try {
            assertFalse(repo.suportaDitadoNativoPc.value)
            assertTrue(repo.conectar(RotaRede.LAN))
            assertTrue(repo.suportaDitadoNativoPc.value)

            ponte.derrubarConexao()
            assertFalse(repo.helloConfirmado.value)
            assertTrue(repo.suportaDitadoNativoPc.value)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `servidor antigo sem capability mantem suportaDitadoNativoPc falso`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val ponte = PonteDitadoFalsa(capacidades = listOf("mesas_v2"))
        val repo = RpcCompanionRepository(ponte, escopo, workspaceId = "ws-1", deviceId = "cel-1", timeoutMs = 1_000L)
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            assertFalse(repo.suportaDitadoNativoPc.value)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `fluxo completo iniciar enviarAudio finalizar cancelar no RpcCompanionRepository`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val ponte = PonteDitadoFalsa(capacidades = listOf("companion_ditado_nativo"))
        val repo = RpcCompanionRepository(ponte, escopo, workspaceId = "ws-1", deviceId = "cel-1", timeoutMs = 1_000L)
        try {
            assertTrue(repo.conectar(RotaRede.LAN))

            val inicio = repo.iniciarDitadoPc("pt")
            assertTrue(inicio.isSuccess)
            val sessao = inicio.getOrThrow()
            assertEquals("abcdef0123456789abcdef0123456789", sessao.sessaoId)
            assertEquals("nemotron", sessao.motor)

            val pcm = byteArrayOf(0x10, 0x00, 0x20, 0x00, 0x30, 0x00, 0x40, 0x00)
            val parcial = repo.enviarAudioDitadoPc(sessao.sessaoId, 0L, pcm)
            assertTrue(parcial.isSuccess)
            assertEquals("olá mundo", parcial.getOrThrow())

            val quadroAudioEnviado =
                ponte.enviados
                    .map(CodecQuadrosRpc::desserializar)
                    .filterIsInstance<QuadroRpc.DitadoAudioReq>()
                    .single()
            assertEquals(sessao.sessaoId, quadroAudioEnviado.sessaoId)
            assertEquals(0L, quadroAudioEnviado.seq)
            assertArrayEquals(pcm, Base64.getDecoder().decode(quadroAudioEnviado.pcm16B64))

            val fim = repo.finalizarDitadoPc(sessao.sessaoId)
            assertTrue(fim.isSuccess)
            assertEquals("Olá mundo.", fim.getOrThrow())

            repo.cancelarDitadoPc(sessao.sessaoId)
            val quadroCancelar =
                ponte.enviados
                    .map(CodecQuadrosRpc::desserializar)
                    .filterIsInstance<QuadroRpc.DitadoCancelarReq>()
                    .single()
            assertEquals(sessao.sessaoId, quadroCancelar.sessaoId)
            // Fluxo normal de ditado não polui erro global.
            assertNull(repo.erroRecente.value)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `iniciarDitadoPc com erro do PC devolve ErroDitadoPc com codigo`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val ponte =
            PonteDitadoFalsa(
                capacidades = listOf("companion_ditado_nativo"),
                erroIniciarCodigo = "ditado_indisponivel",
                erroIniciarMensagem = "Modelo de ditado não carregado.",
            )
        val repo = RpcCompanionRepository(ponte, escopo, workspaceId = "ws-1", deviceId = "cel-1", timeoutMs = 1_000L)
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            val res = repo.iniciarDitadoPc("pt")
            assertTrue(res.isFailure)
            val erro = res.exceptionOrNull() as ErroDitadoPc
            assertEquals("ditado_indisponivel", erro.codigo)
            assertEquals("Modelo de ditado não carregado.", erro.message)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `cancelarDitadoPc eh best-effort e nao lanca quando desconectado`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Unconfined)
        val ponte = PonteDitadoFalsa(capacidades = listOf("companion_ditado_nativo"))
        val repo = RpcCompanionRepository(ponte, escopo, workspaceId = "ws-1", deviceId = "cel-1", timeoutMs = 200L)
        try {
            // Sem conectar: cancelarDitadoPc simplesmente não falha.
            repo.cancelarDitadoPc("abcdef0123456789abcdef0123456789")
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    private class PonteDitadoFalsa(
        private val capacidades: List<String>,
        private val erroIniciarCodigo: String? = null,
        private val erroIniciarMensagem: String? = null,
    ) : PonteTransporte {
        private val entrada = MutableSharedFlow<String>(extraBufferCapacity = 64)
        private val _conectado = MutableStateFlow(false)
        override val conectado: StateFlow<Boolean> = _conectado
        val enviados = CopyOnWriteArrayList<String>()

        fun derrubarConexao() {
            _conectado.value = false
        }

        override fun quadrosRecebidos(): Flow<String> = entrada

        override suspend fun enviarQuadro(json: String): Boolean {
            if (!_conectado.value) return false
            enviados += json
            val resposta =
                when (val q = CodecQuadrosRpc.desserializar(json)) {
                    is QuadroRpc.CompanionHello ->
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = "pc-1",
                            mandatarioNome = "PC",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("ws-1"),
                            servidorUnix = 1_800_000_000L,
                            capacidades = capacidades,
                        )
                    is QuadroRpc.ConversaListarReq ->
                        QuadroRpc.ConversaListarResp(q.requestUuid, ok = true)
                    is QuadroRpc.CompanionMesasListarReq ->
                        QuadroRpc.CompanionMesasListarResp(q.requestUuid, ok = true)
                    is QuadroRpc.DitadoIniciarReq ->
                        if (erroIniciarCodigo != null) {
                            QuadroRpc.DitadoIniciarResp(
                                requestUuid = q.requestUuid,
                                ok = false,
                                erro = erroIniciarMensagem,
                                codigo = erroIniciarCodigo,
                            )
                        } else {
                            QuadroRpc.DitadoIniciarResp(
                                requestUuid = q.requestUuid,
                                ok = true,
                                sessaoId = "abcdef0123456789abcdef0123456789",
                                motor = "nemotron",
                            )
                        }
                    is QuadroRpc.DitadoAudioReq ->
                        QuadroRpc.DitadoAudioResp(
                            requestUuid = q.requestUuid,
                            ok = true,
                            sessaoId = q.sessaoId,
                            seq = q.seq,
                            texto = "olá mundo",
                            motor = "nemotron",
                        )
                    is QuadroRpc.DitadoFinalizarReq ->
                        QuadroRpc.DitadoFinalizarResp(
                            requestUuid = q.requestUuid,
                            ok = true,
                            sessaoId = q.sessaoId,
                            texto = "Olá mundo.",
                        )
                    is QuadroRpc.DitadoCancelarReq ->
                        QuadroRpc.DitadoCancelarResp(requestUuid = q.requestUuid, ok = true)
                    else -> null
                }
            if (resposta != null) entrada.emit(CodecQuadrosRpc.serializar(resposta))
            return true
        }

        override suspend fun reconectar(rota: RotaRede): Boolean {
            _conectado.value = true
            return true
        }

        override fun estaConectado(): Boolean = _conectado.value
    }
}
