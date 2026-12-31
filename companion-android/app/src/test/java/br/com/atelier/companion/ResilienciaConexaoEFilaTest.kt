package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AcaoConversaWire
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.EstadoTextoPendente
import br.com.atelier.companion.data.wire.FilaTextoPendente
import br.com.atelier.companion.data.wire.MesaResumoWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.AVISO_ANEXOS_INCOMPATIVEIS
import br.com.atelier.companion.model.AVISO_RECONEXAO
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.model.EstadoEnvioAnexos
import br.com.atelier.companion.model.AnexoRascunho
import br.com.atelier.companion.model.EnvioAnexosCancelado
import br.com.atelier.companion.model.TAMANHO_CHUNK_ANEXO
import br.com.atelier.companion.platform.network.UploadChunkAckTransporte
import br.com.atelier.companion.platform.network.UploadFinalizadoTransporte
import br.com.atelier.companion.platform.network.UploadIniciadoTransporte
import java.io.File
import java.security.MessageDigest
import org.junit.Assert.assertArrayEquals
import org.junit.Rule
import org.junit.rules.TemporaryFolder
import br.com.atelier.companion.platform.network.BackoffReconexao
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.EstadoPareamento
import br.com.atelier.companion.platform.network.GerenciadorTransporte
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.PonteTransporteUniFfi
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Testes de resiliência de conexão, ciclo de vida em primeiro plano, regressão de conversa ativa,
 * merge/retry da fila de mensagens e blindagem do coletor RPC.
 */
class ResilienciaConexaoEFilaTest {
    @get:Rule val temporarios = TemporaryFolder()

    private class PonteControlavel : PonteTransporte {
        val _conectado = MutableStateFlow(true)
        override val conectado: StateFlow<Boolean> = _conectado
        @Volatile var socketVivo = true

        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 256)
        val reconexoesTentadas = AtomicInteger(0)
        val desconexoesSinalizadas = AtomicInteger(0)

        @Volatile var falhasReconexaoRestantes = 0
        @Volatile var falharEnvio = false
        @Volatile var responderListagens = true
        var conversasNoPc: List<ConversaResumoWire> =
            listOf(
                ConversaResumoWire(
                    "conv-ativa",
                    "Conversa Ativa",
                    "dev-pc",
                    mandatarioGeracao = 1L,
                    capacidades = CapacidadesConversa(enviar = true),
                )
            )
        var antesDeReconectar: suspend () -> Unit = {}
        var antesDoHello: suspend () -> Unit = {}
        var responderHello = true
        var parAtual = "dev-pc"
        var workspaces = listOf("ws-1")
        val operacoesConexao = CopyOnWriteArrayList<String>()
        var antesDaListagem: suspend () -> Unit = {}
        var falharAssinatura = false
        var capabilityUpload = false
        var retomarNoIndice = 0L
        var antesDoAck: suspend (String, Long) -> Unit = { _, _ -> }
        var ultimaRespostaDeEnvioPerdida = false
        val operacoesUpload = CopyOnWriteArrayList<String>()
        val dadosEnviados = CopyOnWriteArrayList<ByteArray>()
        private val arquivosEmUpload = mutableMapOf<String, UploadFinalizadoTransporte>()
        private val sequenciaUploads = AtomicInteger()
        var geracaoUploadEsperada = 1L

        override suspend fun iniciarUploadAnexo(
            bancadaId: String,
            conversaUuid: String,
            geracaoEsperada: Long,
            nome: String,
            mime: String?,
            tamanhoBytes: Long,
            sha256: String,
        ): UploadIniciadoTransporte {
            assertEquals("ws-1", bancadaId)
            assertEquals("conv-ativa", conversaUuid)
            assertEquals(geracaoUploadEsperada, geracaoEsperada)
            val id = "upload-${sequenciaUploads.incrementAndGet()}"
            val fim = UploadFinalizadoTransporte(id, nome, "arquivo", mime, tamanhoBytes, sha256, 1_800_000_060L)
            arquivosEmUpload[id] = fim
            operacoesUpload += "iniciar:$id"
            val total = (tamanhoBytes + TAMANHO_CHUNK_ANEXO - 1) / TAMANHO_CHUNK_ANEXO
            return UploadIniciadoTransporte(id, TAMANHO_CHUNK_ANEXO, total, retomarNoIndice, fim.expiraEm)
        }

        override suspend fun enviarChunkUploadAnexo(
            uploadId: String,
            indice: Long,
            dados: ByteArray,
        ): UploadChunkAckTransporte {
            operacoesUpload += "chunk:$uploadId:$indice"
            dadosEnviados += dados
            antesDoAck(uploadId, indice)
            val bytes = arquivosEmUpload.getValue(uploadId).tamanhoBytes
            return UploadChunkAckTransporte(
                uploadId, indice, indice + 1, (bytes + TAMANHO_CHUNK_ANEXO - 1) / TAMANHO_CHUNK_ANEXO,
            )
        }

        override suspend fun finalizarUploadAnexo(uploadId: String, geracaoEsperada: Long): UploadFinalizadoTransporte {
            assertEquals(geracaoUploadEsperada, geracaoEsperada)
            operacoesUpload += "finalizar:$uploadId"
            return arquivosEmUpload.getValue(uploadId)
        }

        override suspend fun cancelarUploadAnexo(uploadId: String) {
            operacoesUpload += "cancelar:$uploadId"
            arquivosEmUpload.remove(uploadId)
        }

        var mesasNoPc: List<MesaResumoWire> =
            listOf(MesaResumoWire("geral", "Geral", aberta = true, ativa = true))

        var aoComando: (suspend (QuadroRpc.ConversaCmd, PonteControlavel) -> Unit)? = null
        var aoAssinar: (suspend (QuadroRpc.ConversaAssinar, PonteControlavel) -> Unit)? = null

        override fun estaConectado(): Boolean = _conectado.value && socketVivo

        override fun desconectar() {
            operacoesConexao.add("fechar")
            sinalizarDesconectado()
        }

        override suspend fun conectarNoPar(deviceId: String): Boolean {
            desconectar()
            parAtual = deviceId
            return reconectar(RotaRede.LAN)
        }

        override fun sinalizarDesconectado() {
            desconexoesSinalizadas.incrementAndGet()
            socketVivo = false
            _conectado.value = false
        }

        override suspend fun reconectar(rota: RotaRede): Boolean {
            operacoesConexao.add("discar")
            reconexoesTentadas.incrementAndGet()
            antesDeReconectar()
            if (falhasReconexaoRestantes > 0) {
                falhasReconexaoRestantes--
                _conectado.value = false
                socketVivo = false
                return false
            }
            socketVivo = true
            _conectado.value = true
            return true
        }

        override suspend fun enviarQuadro(json: String): Boolean {
            if (falharEnvio || !_conectado.value || !socketVivo) return false
            val q = CodecQuadrosRpc.desserializar(json)
            enviadas.add(q)
            when (q) {
                is QuadroRpc.CompanionHello -> {
                    antesDoHello()
                    if (responderHello) emitir(
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = parAtual,
                            mandatarioNome = "PC",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = workspaces,
                            capacidades = listOf("mesas_v2", "documento_listar") +
                                if (capabilityUpload) listOf("conversa_upload_anexo") else emptyList(),
                        )
                    )
                }
                is QuadroRpc.ConversaListarReq ->
                    if (responderListagens) {
                        antesDaListagem()
                        emitir(QuadroRpc.ConversaListarResp(q.requestUuid, true, conversasNoPc))
                    }
                is QuadroRpc.CompanionMesasListarReq ->
                    if (responderListagens) {
                        antesDaListagem()
                        emitir(QuadroRpc.CompanionMesasListarResp(q.requestUuid, true, mesasNoPc))
                    }
                is QuadroRpc.ConversaPlanoReq ->
                    emitir(QuadroRpc.ConversaPlanoResp(q.requestUuid, true))
                is QuadroRpc.ConversaAssinar -> {
                    if (falharAssinatura) return false
                    aoAssinar?.invoke(q, this)
                }
                is QuadroRpc.ConversaCmd -> {
                    if (ultimaRespostaDeEnvioPerdida) {
                        ultimaRespostaDeEnvioPerdida = false
                        return false
                    }
                    aoComando?.invoke(q, this)
                }
                else -> Unit
            }
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        suspend fun emitir(quadro: QuadroRpc) {
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(quadro))
        }

        suspend fun emitirBruto(raw: String) {
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(raw)
        }
    }

    private suspend fun aguardar(timeoutMs: Long = 3_000L, condicao: () -> Boolean) =
        withTimeout(timeoutMs) { while (!condicao()) delay(10) }

    private fun comRepo(
        timeoutMs: Long = 2_000L,
        capabilityUpload: Boolean = false,
        prazoPrimeiraFotoMs: Long = 8_000L,
        bloco: suspend (RpcCompanionRepository, PonteControlavel, CoroutineScope) -> Unit,
    ) = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteControlavel().apply { this.capabilityUpload = capabilityUpload }
        val seq = AtomicInteger()
        val repo =
            RpcCompanionRepository(
                ponte = ponte,
                escopo = escopo,
                workspaceId = "ws-1",
                deviceId = "cel-1",
                timeoutMs = timeoutMs,
                prazoPrimeiraFotoMs = prazoPrimeiraFotoMs,
                gerarUuid = { "req-${seq.incrementAndGet()}" },
                agora = { 1_800_000_000L },
                backoffReconexao = BackoffReconexao(baseMs = 20L, tetoMs = 60L, sorteio = { 0.0 }),
            )
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            ponte.recebidas.subscriptionCount.first { it > 0 }
            bloco(repo, ponte, escopo)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    // ---- 1. Reconexão automática ao cair ponte.conectado + cold start ----

    @Test
    fun `queda de ponte conectado marca reconectando, reconecta com backoff e refaz hello e assinatura`() =
        comRepo { repo, ponte, _ ->
            repo.abrirConversa("conv-ativa")
            val hellosAntes = ponte.enviadas.count { it is QuadroRpc.CompanionHello }
            val assinaturasAntes =
                ponte.enviadas.count { it is QuadroRpc.ConversaAssinar && it.conversaUuid == "conv-ativa" }

            // Falha na 1ª tentativa de reconexão e passa na 2ª.
            ponte.falhasReconexaoRestantes = 1
            ponte.socketVivo = false
            ponte._conectado.value = false

            // Imediatamente fica visível como reconectando.
            aguardar { repo.conexao.value?.reconectando == true }

            // Supervisor retenta com backoff, reconecta, refaz hello e re-assina a conversa aberta.
            aguardar {
                repo.conexao.value?.reconectando == false &&
                    ponte.enviadas.count { it is QuadroRpc.CompanionHello } > hellosAntes &&
                    ponte.enviadas.count {
                        it is QuadroRpc.ConversaAssinar && it.conversaUuid == "conv-ativa"
                    } > assinaturasAntes
            }
            assertTrue(ponte.reconexoesTentadas.get() >= 3) // inicial + 1 falha + 1 sucesso
        }

    @Test
    fun `cold start com PC fora do ar reconecta sozinho quando o PC volta`(): Unit = runBlocking {
        val nativo = NativoFalso()
        val cifra = CifraFalsa()
        val armazem = ArmazemMemoria()
        val cofre = CofreEstadoTransporte(cifra, armazem)
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        try {
            fun novoGerenciador() =
                GerenciadorTransporte(
                    cofre = cofre,
                    nomeDispositivo = "Pixel 7",
                    criarNativo = { nativo },
                    criarPonte = { n ->
                        PonteTransporteUniFfi(n, cofre, "Pixel 7", esperaEscutaMs = 20, pausaAposErroMs = 5)
                    },
                    criarRepositorio = { ponte, deviceId ->
                        RpcCompanionRepository(
                            ponte,
                            escopo,
                            "",
                            deviceId,
                            timeoutMs = 2_000L,
                            backoffReconexao = BackoffReconexao(baseMs = 20L, tetoMs = 60L, sorteio = { 0.0 }),
                        )
                    },
                    escopo = escopo,
                    backoffColdStart = BackoffReconexao(baseMs = 30L, tetoMs = 60L, sorteio = { 0.0 }),
                )

            // Pareia e depois simula fechamento do app com PC inacessível na abertura seguinte.
            val primeiro = novoGerenciador()
            primeiro.parear("""{"v":1}""")
            primeiro.repositorio.value!!.encerrar()
            nativo.conectado.set(false)
            delay(80)

            nativo.erroConectar = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "sem rede")
            val reaberto = novoGerenciador()
            assertTrue(reaberto.restaurar())
            assertTrue(reaberto.estado.value is EstadoPareamento.Erro)
            assertNull(reaberto.repositorio.value!!.conexao.value)

            // PC volta ao ar: supervisor de cold start conecta sem tocar em nenhum botão.
            nativo.erroConectar = null
            aguardar { reaberto.repositorio.value?.conexao?.value != null }
            assertEquals(EstadoPareamento.Ocioso, reaberto.estado.value)
            assertEquals("PC do Paulo", reaberto.repositorio.value!!.conexao.value?.mandatario?.nome)
            reaberto.repositorio.value?.encerrar()
        } finally {
            escopo.cancel()
        }
    }

    // ---- 2. Refresh ao entrar em primeiro plano ----

    @Test
    fun `sincronizarAoVoltarAoPrimeiroPlano atualiza mesas, conversas, forca reassinatura e refresh de documento`() =
        comRepo { repo, ponte, _ ->
            repo.abrirConversa("conv-ativa")
            val listarAntes = ponte.enviadas.count { it is QuadroRpc.ConversaListarReq }
            val mesasAntes = ponte.enviadas.count { it is QuadroRpc.CompanionMesasListarReq }
            val assinarAntes = ponte.enviadas.count { it is QuadroRpc.ConversaAssinar }
            val docGatilhoAntes = repo.gatilhoRefreshDocumento.value

            ponte.mesasNoPc =
                listOf(
                    MesaResumoWire("geral", "Geral", aberta = true, ativa = true),
                    MesaResumoWire("item:99", "Nova Bancada", aberta = true),
                )

            repo.sincronizarAoVoltarAoPrimeiroPlano()

            assertTrue(ponte.enviadas.count { it is QuadroRpc.ConversaListarReq } > listarAntes)
            assertTrue(ponte.enviadas.count { it is QuadroRpc.CompanionMesasListarReq } > mesasAntes)
            assertTrue(
                "Deve pedir uma nova foto da conversa ativa",
                ponte.enviadas.count { it is QuadroRpc.ConversaAssinar } > assinarAntes,
            )
            assertEquals(docGatilhoAntes + 1L, repo.gatilhoRefreshDocumento.value)
            assertEquals(listOf("geral", "item:99"), repo.mesas.value.map { it.chave })
        }

    @Test
    fun `primeiro plano serializa listas atrasadas e preserva canal e menu de anexos`() =
        comRepo(timeoutMs = 500L, capabilityUpload = true) { repo, ponte, escopo ->
            repo.abrirConversa("conv-ativa")
            aguardar { repo.mesas.value.isNotEmpty() }
            val liberarListas = CompletableDeferred<Unit>()
            val listasEmEspera = AtomicInteger()
            ponte.antesDaListagem = {
                listasEmEspera.incrementAndGet()
                liberarListas.await()
            }
            val retorno = escopo.async { repo.sincronizarAoVoltarAoPrimeiroPlano() }
            try {
                aguardar { listasEmEspera.get() == 1 }
                assertFalse(retorno.isCompleted)
                assertTrue(estadoAnexos(repo).permiteAnexar)
            } finally {
                liberarListas.complete(Unit)
            }
            retorno.await()
            assertEquals(2, listasEmEspera.get())

            // As duas respostas podem expirar na mesma volta da câmera sem invalidar o canal.
            ponte.responderListagens = false
            repo.sincronizarAoVoltarAoPrimeiroPlano()
            assertTrue(repo.helloConfirmado.value)
            assertEquals(0, ponte.desconexoesSinalizadas.get())
            assertEquals(EstadoEnvioAnexos.DISPONIVEL, estadoAnexos(repo))
        }

    @Test
    fun `ack da pergunta recupera snapshot do fio sem repetir resposta`() =
        comRepo { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"ev","i":11,"ev":{"tipo":"pergunta","spec":{"pergunta":"Posso seguir?"}}}}"""
            )
            aguardar { repo.pergunta.value.evento == 11L }
            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            ponte.aoAssinar = { q, p ->
                assertEquals(conv, q.conversaUuid)
                assertNull(q.ultimoEvento)
                p.emitirBruto(
                    """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                    "evento":{"op":"tudo","eventos":[{"tipo":"texto","texto":"Continuei após a resposta"}]}}"""
                )
            }
            val antes = ponte.enviadas.count { it is QuadroRpc.ConversaAssinar }

            repo.responderPergunta(11L, "Sim")

            aguardar { repo.eventos.value.any { it.texto == "Continuei após a resposta" } }
            val comando = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>().single()
            assertEquals(AcaoConversaWire.Responder(11L, """"Sim""""), comando.acao)
            assertEquals(antes + 1, ponte.enviadas.count { it is QuadroRpc.ConversaAssinar })
        }

    @Test
    fun `abrir conversa novamente repete assinatura cujo envio falhou`() =
        comRepo { repo, ponte, _ ->
            ponte.falharAssinatura = true
            repo.abrirConversa("conv-outra")
            ponte.falharAssinatura = false
            repo.abrirConversa("conv-outra")

            assertEquals(2, ponte.enviadas.filterIsInstance<QuadroRpc.ConversaAssinar>()
                .count { it.conversaUuid == "conv-outra" })
        }

    @Test
    fun `sincronizarAoVoltarAoPrimeiroPlano detecta queda silenciosa e dispara reconexao`() =
        comRepo(timeoutMs = 150L) { repo, ponte, _ ->
            // Segura o transporte até observar o estado de reconexão.
            val liberarReconexao = CompletableDeferred<Unit>()
            ponte.antesDeReconectar = { liberarReconexao.await() }
            ponte.socketVivo = false
            repo.sincronizarAoVoltarAoPrimeiroPlano()

            aguardar { ponte.desconexoesSinalizadas.get() == 1 }
            aguardar { repo.conexao.value?.reconectando == true }

            ponte.responderListagens = true
            liberarReconexao.complete(Unit)
            aguardar { repo.conexao.value?.reconectando == false && ponte.estaConectado() }
        }

    // ---- 3. Regressão _conversaAtiva / ehAtual ----

    @Test
    fun `atualizarConversas nao sobrescreve conversa aberta fora da lista de ativas e deltas seguem funcionando`() =
        comRepo { repo, ponte, _ ->
            val historica = "conv-historico-99"
            repo.abrirConversa(historica)
            assertEquals(historica, repo.conversaAtiva.value)

            // Servidor lista apenas outra conversa ativa (não inclui a conversa do histórico aberta).
            ponte.conversasNoPc =
                listOf(
                    ConversaResumoWire(
                        "conv-outra-viva",
                        "Outra Viva",
                        "dev-pc",
                        1L,
                        CapacidadesConversa(enviar = true),
                    )
                )
            repo.atualizarConversas()

            // A conversa aberta NÃO foi substituída pela primeira da lista.
            assertEquals(historica, repo.conversaAtiva.value)

            // Deltas de eventos e fila da conversa aberta continuam sendo aplicados!
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$historica","mandatario_geracao":2,
                "evento":{"op":"tudo","trabalhando":true,"fila":[{"id":7,"texto":"aguardando","oculto":false,"retorno":null}],
                "eventos":[{"seq":0,"tipo":"usuario","texto":"Oi do histórico"}]}}"""
            )
            aguardar { repo.eventos.value.any { it.conversa == historica } }
            assertEquals("Oi do histórico", repo.eventos.value.single().texto)
            assertEquals(listOf(7L), repo.fila.value.map { it.id })

            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$historica","mandatario_geracao":2,
                "evento":{"op":"ev","i":1,"ev":{"tipo":"texto","agente":"claude","texto":"Resposta ao vivo"}}}"""
            )
            aguardar { repo.eventos.value.size == 2 }
            assertEquals("Resposta ao vivo", repo.eventos.value[1].texto)
        }

    // ---- 4. atualizarFila com meta stale + anexos sem texto ----

    @Test
    fun `meta stale com fila vazia durante envio em voo nao apaga item otimista e aceita anexo sem texto`() =
        comRepo { repo, ponte, escopo ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            repo.emResposta.value = conv

            val comandoRecebido = CompletableDeferred<QuadroRpc.ConversaCmd>()
            val liberarResposta = CompletableDeferred<Unit>()
            ponte.aoComando = { cmd, p ->
                comandoRecebido.complete(cmd)
                liberarResposta.await()
                p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true))
            }

            val envioJob = escopo.async { repo.enviarMensagem(conv, "mensagem importante") }
            val cmd = withTimeout(2_000L) { comandoRecebido.await() }
            assertEquals(1, repo.fila.value.size)
            assertTrue(repo.fila.value.single().pendente)

            // Chega um `meta` em trânsito (ex.: usage_update) com fila vazia!
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"meta","trabalhando":true,"fila":[]}}"""
            )
            delay(80)

            // Item otimista DEVE continuar visível na fila!
            assertEquals(1, repo.fila.value.size)
            assertEquals("mensagem importante", repo.fila.value.single().texto)
            assertTrue(repo.fila.value.single().pendente)

            // Agora chega o `meta` real com o item confirmado + um item que só tem anexo!
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"meta","trabalhando":true,"fila":[
                    {"id":50,"texto":"mensagem importante","oculto":false,"retorno":null},
                    {"id":51,"texto":"","anexos":[{"nome":"print.png"}],"oculto":false,"retorno":null}
                ]}}"""
            )
            liberarResposta.complete(Unit)
            envioJob.await()

            aguardar { repo.fila.value.map { it.id } == listOf(50L, 51L) }
            assertFalse(repo.fila.value[0].pendente)
            assertEquals("📎 print.png", repo.fila.value[1].texto)
            assertEquals(AcaoConversaWire.Enviar("mensagem importante"), cmd.acao)
        }

    @Test
    fun `cmdResp ok antes do meta novo e meta stale com fila vazia preservam otimista ate conciliacao`() =
        comRepo { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            repo.emResposta.value = conv

            // Servidor devolve ok=true imediatamente (enfileirou no canal mpsc do ator),
            // ANTES de emitir o `meta` novo com o item na fila.
            ponte.aoComando = { cmd, p ->
                p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true))
            }

            repo.enviarMensagem(conv, "enfileirada sem piscar")

            // Logo após ok=true (antes do meta novo): otimista continua visível sem piscar!
            assertEquals(1, repo.fila.value.size)
            assertTrue(repo.fila.value.single().id < 0)
            assertTrue(repo.fila.value.single().pendente)
            assertEquals("enfileirada sem piscar", repo.fila.value.single().texto)

            // Chega um `meta` stale que já estava em trânsito com `fila: []`: otimista segue visível!
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"meta","trabalhando":true,"fila":[]}}"""
            )
            delay(80)
            assertEquals(1, repo.fila.value.size)
            assertTrue(repo.fila.value.single().id < 0)
            assertEquals("enfileirada sem piscar", repo.fila.value.single().texto)

            // Chega o `meta` novo com o item real: substitui o otimista sem duplicar!
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"meta","trabalhando":true,"fila":[{"id":1,"texto":"enfileirada sem piscar","oculto":false,"retorno":null}]}}"""
            )
            aguardar { repo.fila.value.map { it.id } == listOf(1L) }
            assertEquals(1, repo.fila.value.size)
            assertFalse(repo.fila.value.single().pendente)
            assertEquals("enfileirada sem piscar", repo.fila.value.single().texto)
        }

    // ---- 5. Auto-retry em geracao_divergente (inline e via snapshot tudo) ----

    @Test
    fun `geracao_divergente com nova_geracao inline retenta 1 vez com novo requestUuid e entrega`() =
        comRepo { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            val cmds = CopyOnWriteArrayList<QuadroRpc.ConversaCmd>()

            ponte.aoComando = { cmd, p ->
                cmds.add(cmd)
                if (cmds.size == 1) {
                    p.emitir(
                        QuadroRpc.ConversaCmdResp(
                            requestUuid = cmd.requestUuid,
                            ok = false,
                            codigo = "geracao_divergente",
                            erro = "geração mudou",
                            novaGeracao = 7L,
                        )
                    )
                } else {
                    p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true))
                }
            }

            repo.enviarMensagem(conv, "segue agora")

            assertEquals(2, cmds.size)
            assertEquals(1L, cmds[0].geracaoEsperada)
            assertEquals(7L, cmds[1].geracaoEsperada)
            assertNotEquals("Retry deve gerar novo request_uuid", cmds[0].requestUuid, cmds[1].requestUuid)
            assertTrue("Não deve ficar item falho após retry bem-sucedido", repo.fila.value.none { it.falhou })
        }

    @Test
    fun `geracao_divergente sem nova_geracao inline aprende pelo tudo da reassinatura e entrega na 2a tentativa`() =
        comRepo { repo, ponte, _ ->
            // Conversa fora da lista de ativas (cenário Desktop v0.9.2-rc.2).
            val conv = "conv-aba-antiga"
            repo.abrirConversa(conv)
            val cmds = CopyOnWriteArrayList<QuadroRpc.ConversaCmd>()

            ponte.aoAssinar = { req, p ->
                if (req.conversaUuid == conv && cmds.isNotEmpty()) {
                    // Snapshot `tudo` traz a geração real (4) do servidor v0.9.2-rc.2.
                    p.emitirBruto(
                        """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":4,
                        "evento":{"op":"tudo","trabalhando":false,"eventos":[]}}"""
                    )
                }
            }
            ponte.aoComando = { cmd, p ->
                cmds.add(cmd)
                if (cmds.size == 1) {
                    // Servidor v0.9.2-rc.2 não manda `nova_geracao` inline.
                    p.emitir(
                        QuadroRpc.ConversaCmdResp(
                            requestUuid = cmd.requestUuid,
                            ok = false,
                            codigo = "geracao_divergente",
                            erro = "geração divergente",
                        )
                    )
                } else {
                    p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true))
                }
            }

            repo.enviarMensagem(conv, "tenta pelo tudo")

            assertEquals(2, cmds.size)
            assertEquals(0L, cmds[0].geracaoEsperada)
            assertEquals(4L, cmds[1].geracaoEsperada)
            assertNotEquals(cmds[0].requestUuid, cmds[1].requestUuid)
            assertTrue(repo.fila.value.none { it.falhou })
        }

    // ---- 6. Falha definitiva mantém item falho + reenviarItemFalho + tirarDaFila(id <= 0) ----

    @Test
    fun `falha definitiva preserva mensagem na fila com erro, permite reenviar e tirarDaFila local`() =
        comRepo(timeoutMs = 5_000L) { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)

            // 6a) Desconectado: falha imediata (sem esperar 5s de timeout) e mensagem fica visível como falha!
            ponte.falharEnvio = true
            val inicio = System.currentTimeMillis()
            repo.enviarMensagem(conv, "nao pode sumir")
            val duracao = System.currentTimeMillis() - inicio
            assertTrue("Deveria falhar imediatamente sem esperar timeout (levou ${duracao}ms)", duracao < 1_000L)

            val falho = repo.fila.value.single()
            assertTrue(falho.id < 0)
            assertEquals("nao pode sumir", falho.texto)
            assertTrue(falho.falhou)
            assertFalse(falho.pendente)
            assertNotNull(falho.erro)
            assertNotNull(repo.erroRecente.value)

            // Reconectar preserva itens falhos da conversa aberta.
            ponte.falharEnvio = false
            repo.reconectar()
            assertEquals(1, repo.fila.value.size)
            assertTrue(repo.fila.value.single().falhou)

            // 6b) Reenviar item falho entrega com sucesso e limpa o item falho!
            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            repo.reenviarItemFalho(conv, falho.id)
            assertTrue(repo.fila.value.none { it.falhou })

            // 6c) Falha por nao_eh_mandatario mantém item falho sem auto-retry e tirarDaFila(id <= 0) remove limpo.
            ponte.aoComando = { cmd, p ->
                p.emitir(
                    QuadroRpc.ConversaCmdResp(
                        requestUuid = cmd.requestUuid,
                        ok = false,
                        codigo = "nao_eh_mandatario",
                        erro = "outro PC assumiu",
                    )
                )
            }
            val cmdsAntes = ponte.enviadas.count { it is QuadroRpc.ConversaCmd }
            repo.enviarMensagem(conv, "mensagem descartavel")
            assertEquals(cmdsAntes + 1, ponte.enviadas.count { it is QuadroRpc.ConversaCmd })
            val falhoMandatario = repo.fila.value.single()
            assertTrue(falhoMandatario.falhou)
            assertEquals("outro PC assumiu", falhoMandatario.erro)

            val enviadasAntesTirar = ponte.enviadas.size
            repo.tirarDaFila(conv, falhoMandatario.id)
            assertTrue(repo.fila.value.isEmpty())
            assertEquals(
                "Remover item local (id <= 0) não envia comando ao PC",
                enviadasAntesTirar,
                ponte.enviadas.size,
            )
        }

    private fun anexo(nome: String, dados: ByteArray): AnexoRascunho {
        val arquivo = temporarios.newFile(nome).apply { writeBytes(dados) }
        val hash = MessageDigest.getInstance("SHA-256").digest(dados).joinToString("") { "%02x".format(it) }
        return AnexoRascunho(nome, nome, "application/octet-stream", dados.size.toLong(), hash, false, arquivo)
    }

    @Test
    fun `upload retoma no offset do PC, confirma bytes e envia anexo sem legenda`() =
        comRepo(capabilityUpload = true) { repo, ponte, escopo ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            repo.emResposta.value = conv
            assertTrue(repo.suportaUploadAnexo.value)
            val chunk = TAMANHO_CHUNK_ANEXO.toInt()
            val dados = ByteArray(2 * chunk + 29) { (it / chunk + 1).toByte() }
            val arquivo = anexo("dados.bin", dados)
            ponte.retomarNoIndice = 1L
            val ultimoChunk = CompletableDeferred<Unit>()
            val liberarAck = CompletableDeferred<Unit>()
            ponte.antesDoAck = { _, indice ->
                if (indice == 2L) {
                    ultimoChunk.complete(Unit)
                    liberarAck.await()
                }
            }
            val comando = CompletableDeferred<QuadroRpc.ConversaCmd>()
            val liberarComando = CompletableDeferred<Unit>()
            ponte.aoComando = { cmd, p ->
                comando.complete(cmd)
                liberarComando.await()
                p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true))
            }

            val tarefa = escopo.async { repo.enviarMensagem(conv, "", listOf(arquivo)) }
            withTimeout(2_000L) { ultimoChunk.await() }
            assertEquals(2 * TAMANHO_CHUNK_ANEXO, repo.progressoUploadAnexo.value?.bytesConfirmados)
            assertEquals(dados.size.toLong(), repo.progressoUploadAnexo.value?.totalBytes)
            assertFalse(comando.isCompleted)
            liberarAck.complete(Unit)

            val cmd = withTimeout(2_000L) { comando.await() }
            assertEquals(AcaoConversaWire.Enviar("", listOf("upload-1")), cmd.acao)
            assertEquals(listOf("iniciar:upload-1", "chunk:upload-1:1", "chunk:upload-1:2", "finalizar:upload-1"),
                ponte.operacoesUpload)
            assertArrayEquals(dados.copyOfRange(chunk, chunk * 2), ponte.dadosEnviados[0])
            assertArrayEquals(dados.copyOfRange(chunk * 2, dados.size), ponte.dadosEnviados[1])
            assertEquals(false, repo.progressoUploadAnexo.value?.cancelavel)
            assertTrue(repo.fila.value.single().pendente)

            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"meta","fila":[{"id":50,"texto":"","anexos":[
                    {"nome":"dados.bin","tipo":"arquivo","tamanho":${dados.size}}
                ]}]}}"""
            )
            aguardar { repo.fila.value.singleOrNull()?.id == 50L }
            liberarComando.complete(Unit)
            tarefa.await()
            assertFalse(arquivo.arquivoLocal.exists())
            assertNull(repo.progressoUploadAnexo.value)
        }

    @Test
    fun `cancelar entre chunks cancela o parcial e o anexo ja finalizado`() =
        comRepo(capabilityUpload = true) { repo, ponte, escopo ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            val lote = listOf(anexo("primeiro.bin", byteArrayOf(1)),
                anexo("segundo.bin", ByteArray(TAMANHO_CHUNK_ANEXO.toInt() + 1)))
            val segundo = CompletableDeferred<Unit>()
            val liberarAck = CompletableDeferred<Unit>()
            ponte.antesDoAck = { id, _ ->
                if (id == "upload-2") {
                    segundo.complete(Unit)
                    liberarAck.await()
                }
            }
            val tarefa = escopo.async {
                runCatching { repo.enviarMensagem(conv, "legenda", lote) }.exceptionOrNull()
            }
            withTimeout(2_000L) { segundo.await() }
            assertTrue(repo.progressoUploadAnexo.value?.cancelavel == true)
            repo.cancelarUploadAnexos(conv)
            liberarAck.complete(Unit)
            assertTrue(tarefa.await() is EnvioAnexosCancelado)
            assertEquals(
                listOf("iniciar:upload-1", "chunk:upload-1:0", "finalizar:upload-1", "iniciar:upload-2",
                    "chunk:upload-2:0", "cancelar:upload-2", "cancelar:upload-1"),
                ponte.operacoesUpload,
            )
            assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaCmd })
            assertTrue(lote.all { it.arquivoLocal.exists() })
            assertTrue(repo.fila.value.isEmpty())
        }

    @Test
    fun `falha no chunk preserva anexos e reenvia o lote na ordem`() =
        comRepo(capabilityUpload = true) { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            val lote = listOf(anexo("a.bin", byteArrayOf(1)), anexo("b.bin", byteArrayOf(2)))
            ponte.antesDoAck = { _, _ -> error("Conexão perdida no chunk.") }
            repo.enviarMensagem(conv, "", lote)
            val falho = repo.fila.value.single()
            assertTrue(falho.falhou)
            assertEquals(lote, falho.anexos)
            assertTrue(lote.all { it.arquivoLocal.exists() })
            assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaCmd })

            ponte.antesDoAck = { _, _ -> }
            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            repo.reenviarItemFalho(conv, falho.id)
            assertEquals(AcaoConversaWire.Enviar("", listOf("upload-2", "upload-3")),
                ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>().single().acao)
            assertTrue(repo.fila.value.none { it.falhou })
            assertTrue(lote.none { it.arquivoLocal.exists() })
        }

    @Test
    fun `falhas transitorias de chunk preservam parcial para retomar pelo indice`() =
        comRepo(capabilityUpload = true) { repo, ponte, _ ->
            val conv = "conv-ativa"
            val falhas = listOf(
                ErroTransporte(CodigoErroTransporte.PRAZO_ESGOTADO, "Prazo esgotado."),
                ErroTransporte(CodigoErroTransporte.UPLOAD_RECUSADO, "SHA divergente.",
                    codigoServidor = "sha_chunk_divergente"),
            )
            repo.abrirConversa(conv)
            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            for ((vez, falha) in falhas.withIndex()) {
                ponte.retomarNoIndice = 0L
                val arquivo = anexo("parcial-$vez.bin", ByteArray(TAMANHO_CHUNK_ANEXO.toInt() + 1))
                ponte.antesDoAck = { _, indice -> if (indice == 1L) throw falha }
                repo.enviarMensagem(conv, "", listOf(arquivo))
                assertTrue(ponte.operacoesUpload.none { it.startsWith("cancelar:") })

                ponte.retomarNoIndice = 1L
                ponte.antesDoAck = { _, _ -> }
                val antes = ponte.dadosEnviados.size
                repo.reenviarItemFalho(conv, repo.fila.value.single { it.falhou }.id)
                assertEquals(listOf(1), ponte.dadosEnviados.drop(antes).map { it.size })
                assertFalse(arquivo.arquivoLocal.exists())
            }
        }

    @Test
    fun `geracao divergente durante upload atualiza lista e snapshot para o reenvio`() =
        comRepo(capabilityUpload = true) { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            val arquivo = anexo("geracao.bin", byteArrayOf(1))
            ponte.antesDoAck = { _, _ ->
                throw ErroTransporte(CodigoErroTransporte.UPLOAD_RECUSADO, "A geração mudou.",
                    codigoServidor = "geracao_divergente")
            }
            ponte.conversasNoPc = ponte.conversasNoPc.map { it.copy(mandatarioGeracao = 2L) }
            val assinaturas = ponte.enviadas.count { it is QuadroRpc.ConversaAssinar }
            val listas = ponte.enviadas.count { it is QuadroRpc.ConversaListarReq }
            repo.enviarMensagem(conv, "", listOf(arquivo))
            assertEquals(assinaturas + 1, ponte.enviadas.count { it is QuadroRpc.ConversaAssinar })
            assertEquals(listas + 1, ponte.enviadas.count { it is QuadroRpc.ConversaListarReq })

            ponte.antesDoAck = { _, _ -> }
            ponte.geracaoUploadEsperada = 2L
            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            repo.reenviarItemFalho(conv, repo.fila.value.single { it.falhou }.id)
            assertEquals(2L, ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>().single().geracaoEsperada)
        }

    @Test
    fun `reenvio apos perda da resposta reaproveita UUID e uploads finalizados`() =
        comRepo(capabilityUpload = true) { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            val arquivo = anexo("relatorio.bin", byteArrayOf(7))
            ponte.ultimaRespostaDeEnvioPerdida = true
            repo.enviarMensagem(conv, "", listOf(arquivo))
            val falho = repo.fila.value.single()
            assertEquals(listOf(arquivo), falho.anexos)
            assertTrue(arquivo.arquivoLocal.exists())

            repo.reconectar()
            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            repo.reenviarItemFalho(conv, falho.id)
            val comandos = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>()
            assertEquals(2, comandos.size)
            assertEquals(comandos[0], comandos[1])
            assertEquals(listOf("iniciar:upload-1", "chunk:upload-1:0", "finalizar:upload-1"),
                ponte.operacoesUpload)
            assertFalse(arquivo.arquivoLocal.exists())
        }

    @Test
    fun `cancelar reenvio preserva upload de entrega incerta no PC e limpa IDs locais`() =
        comRepo(capabilityUpload = true) { repo, ponte, escopo ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            val arquivo = anexo("entrega-incerta.bin", byteArrayOf(7))
            ponte.ultimaRespostaDeEnvioPerdida = true
            repo.enviarMensagem(conv, "", listOf(arquivo))
            val falho = repo.fila.value.single()
            val reenviado = CompletableDeferred<Unit>()
            ponte.aoComando = { _, _ ->
                reenviado.complete(Unit)
                CompletableDeferred<Unit>().await()
            }

            val tarefa = escopo.async { repo.reenviarItemFalho(conv, falho.id) }
            withTimeout(2_000L) { reenviado.await() }
            tarefa.cancel()
            tarefa.join()

            val restaurado = repo.fila.value.single { it.falhou }
            assertEquals(falho.requestUuid, restaurado.requestUuid)
            assertTrue(restaurado.uploads.isEmpty())
            assertTrue(ponte.operacoesUpload.none { it.startsWith("cancelar:") })
            assertTrue(arquivo.arquivoLocal.exists())
        }

    @Test
    fun `troca para par sem a capability confirma incompatibilidade e permite texto`() =
        comRepo(capabilityUpload = true) { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)
            ponte.capabilityUpload = false
            repo.conectarNoPc("par-antigo")
            repo.abrirConversa("conv-ativa")
            assertFalse(repo.suportaUploadAnexo.value)
            assertEquals(EstadoEnvioAnexos.INCOMPATIVEL, estadoAnexos(repo))

            val arquivo = anexo("nao-enviar.bin", byteArrayOf(1))
            repo.enviarMensagem(conv, "com anexo", listOf(arquivo))
            val falho = repo.fila.value.single()
            assertTrue(falho.falhou)
            assertEquals(AVISO_ANEXOS_INCOMPATIVEIS, falho.erro)
            assertEquals(listOf(arquivo), falho.anexos)
            assertTrue(ponte.operacoesUpload.isEmpty())
            assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaCmd })

            ponte.aoComando = { cmd, p -> p.emitir(QuadroRpc.ConversaCmdResp(cmd.requestUuid, ok = true)) }
            repo.enviarMensagem(conv, "só texto")
            assertEquals(AcaoConversaWire.Enviar("só texto"),
                ponte.enviadas.filterIsInstance<QuadroRpc.ConversaCmd>().single().acao)
            repo.tirarDaFila(conv, falho.id)
            assertFalse(arquivo.arquivoLocal.exists())
        }

    // ---- 7. Blindagem do coletor (JSON inválido, exceção, erro_controle) ----

    @Test
    fun `json invalido e erro_controle nao matam o coletor e quadros seguintes seguem funcionando`() =
        comRepo { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)

            // JSON quebrado e quadro com campo obrigatório ausente.
            ponte.emitirBruto("{json quebrado!!!")
            ponte.emitirBruto("""{"tipo":"conversa_cmd_resp"}""")

            // Quadro erro_controle decodificado e registrado em ultimoErroRpc / erroRecente.
            ponte.emitirBruto("""{"tipo":"erro_controle","codigo":"limite_taxa","mensagem":"Muitas requisições"}""")
            aguardar { repo.ultimoErroRpc.value?.codigo == "limite_taxa" }
            assertEquals("Muitas requisições", repo.erroRecente.value)

            // Coletor segue vivo e processa normalmente os quadros seguintes!
            ponte.emitirBruto(
                """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conv","mandatario_geracao":1,
                "evento":{"op":"tudo","trabalhando":false,"eventos":[{"seq":0,"tipo":"usuario","texto":"Coletor vivo"}]}}"""
            )
            aguardar { repo.eventos.value.any { it.texto == "Coletor vivo" } }
            assertEquals("Coletor vivo", repo.eventos.value.single().texto)
        }
    private fun estadoAnexos(repo: RpcCompanionRepository) =
        EstadoEnvioAnexos.daSessao(repo.helloConfirmado.value, repo.suportaUploadAnexo.value)

    @Test
    fun `queda temporaria mantem o mais e o envio espera o hello do mesmo par`() =
        comRepo(capabilityUpload = true) { repo, ponte, escopo ->
            val conversa = "conv-ativa"
            val arquivo = anexo("camera.png", byteArrayOf(1, 2))
            val helloIniciado = CompletableDeferred<Unit>()
            val responder = CompletableDeferred<Unit>()
            ponte.antesDoHello = {
                helloIniciado.complete(Unit)
                responder.await()
            }
            ponte.aoComando = { q, p -> p.emitir(QuadroRpc.ConversaCmdResp(q.requestUuid, true)) }
            ponte.sinalizarDesconectado()
            withTimeout(3_000L) { helloIniciado.await() }
            assertTrue(ponte.estaConectado())
            assertFalse(repo.helloConfirmado.value)
            assertTrue(repo.suportaUploadAnexo.value)
            assertTrue(estadoAnexos(repo).permiteAnexar)
            assertEquals(AVISO_RECONEXAO, estadoAnexos(repo).aviso)
            val envio = escopo.async(start = CoroutineStart.UNDISPATCHED) { repo.enviarMensagem(conversa, "", listOf(arquivo)) }
            try {
                assertFalse(envio.isCompleted)
                assertTrue(ponte.operacoesUpload.isEmpty())
                assertTrue(arquivo.arquivoLocal.exists())
            } finally {
                responder.complete(Unit)
            }
            withTimeout(3_000L) { envio.await() }
            assertEquals(EstadoEnvioAnexos.DISPONIVEL, estadoAnexos(repo))
            assertTrue(repo.fila.value.none { it.falhou })
            assertFalse(arquivo.arquivoLocal.exists())
        }

    @Test
    fun `anexo enviado antes do hello novo e preservado com motivo de reconexao`() =
        comRepo(timeoutMs = 250L) { repo, ponte, escopo ->
            val arquivo = anexo("galeria.png", byteArrayOf(1))
            val emHello = CompletableDeferred<Unit>()
            val liberar = CompletableDeferred<Unit>()
            ponte.antesDoHello = {
                emHello.complete(Unit)
                liberar.await()
            }
            val troca = escopo.async { repo.conectarNoPc("par-novo") }
            withTimeout(2_000L) { emHello.await() }
            assertTrue(ponte.estaConectado())
            assertEquals(EstadoEnvioAnexos.AGUARDANDO_REDE, estadoAnexos(repo))
            repo.enviarMensagem("conv-ativa", "", listOf(arquivo))
            liberar.complete(Unit)
            troca.cancelAndJoin()
            assertEquals(AVISO_RECONEXAO, repo.fila.value.single().erro)
            assertTrue(arquivo.arquivoLocal.exists())
            assertTrue(ponte.operacoesUpload.isEmpty())
        }

    @Test
    fun `hello vencido fecha o canal antes de rediscar`() =
        comRepo(timeoutMs = 150L, capabilityUpload = true) { repo, ponte, _ ->
            ponte.responderHello = false
            assertFalse(repo.conectar())
            assertFalse(ponte.estaConectado())
            assertTrue(repo.suportaUploadAnexo.value)
            ponte.responderHello = true
            assertTrue(repo.conectar())
            assertTrue(repo.helloConfirmado.value)
            assertTrue(ponte.operacoesConexao.zipWithNext().any { it == ("discar" to "fechar") })
            assertTrue(ponte.operacoesConexao.zipWithNext().any { it == ("fechar" to "discar") })
        }

    @Test
    fun `polling fecha canal zumbi depois de ciclos consecutivos sem resposta`() =
        comRepo(timeoutMs = 100L) { repo, ponte, _ ->
            aguardar { repo.mesas.value.isNotEmpty() }
            ponte.responderListagens = false
            repeat(2) { repo.atualizarListasEmSegundoPlano() }
            assertEquals(0, ponte.desconexoesSinalizadas.get())
            ponte.antesDeReconectar = { ponte.responderListagens = true }
            repo.atualizarListasEmSegundoPlano()
            aguardar { ponte.reconexoesTentadas.get() > 1 && repo.helloConfirmado.value }
            assertEquals(listOf("discar", "fechar", "discar"), ponte.operacoesConexao.toList())
        }

    @Test
    fun `assinatura sem foto repete dentro do limite ate aplicar a foto`() =
        comRepo(prazoPrimeiraFotoMs = 100L) { repo, ponte, _ ->
            val pedidos = AtomicInteger()
            ponte.aoAssinar = { q, p ->
                if (pedidos.incrementAndGet() == 2) {
                    p.foto(q.conversaUuid, """[{"seq":5,"tipo":"texto","texto":"Fio recuperado"}]""")
                }
            }
            repo.assinarConversa("conv-historica")
            aguardar { repo.eventos.value.any { it.texto == "Fio recuperado" } }
            repo.abrirConversa("conv-historica")
            assertEquals(2, pedidos.get())
        }

    @Test
    fun `foto encerra pergunta e espera antigas sem remover a pergunta do historico`() =
        comRepo { repo, ponte, _ ->
            val conversa = "conv-ativa"
            repo.abrirConversa(conversa)
            ponte.foto(conversa, """[{"seq":2,"tipo":"pergunta","spec":{"pergunta":"Qual cor?"},"resposta":null}]""",
                ""","estado":{"esperas":[{"o_que":"CI antigo"}]}""")
            aguardar { repo.pergunta.value.titulo == "Qual cor?" && repo.tarefas.value.isNotEmpty() }
            ponte.foto(conversa, """[{"seq":70,"tipo":"texto","texto":"Fio atual"}]""")
            aguardar { repo.eventos.value.any { "Fio atual" in it.texto } }
            assertTrue(repo.pergunta.value.titulo.isEmpty())
            assertTrue(repo.tarefas.value.isEmpty())
            assertTrue(repo.eventos.value.any { "Qual cor?\n(encerrada)" in it.texto })
            assertFalse(repo.eventos.value.any { "(aguardando resposta)" in it.texto })
        }

    private suspend fun PonteControlavel.foto(conversa: String, eventos: String, extras: String = "") {
        emitirBruto(
            """{"tipo":"conversa_streaming","bancada_id":"ws-1","conversa_uuid":"$conversa","mandatario_geracao":1,
                "evento":{"op":"tudo","eventos":$eventos$extras}}"""
        )
    }

    @Test
    fun `fila em disco preserva recusas excecoes cancelamento e workspace e retenta com a mesma chave`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val arquivo = File(temporarios.root, "fila.json")
        val ponte = PonteControlavel().apply { workspaces = listOf("ws-1", "ws-2") }
        fun repositorio(fila: FilaTextoPendente) =
            RpcCompanionRepository(ponte, escopo, "ws-1", "cel-1", timeoutMs = 300L, filaTexto = fila)
        val fila = FilaTextoPendente(arquivo)
        val repo = repositorio(fila)
        val conversa = "conv-ativa"
        try {
            assertTrue(repo.conectar())
            repo.abrirConversa(conversa)
            repo.somenteLeitura.value = true
            repo.enviarMensagem(conversa, "somente leitura")
            repo.somenteLeitura.value = false
            ponte.aoComando = { q, p -> p.emitir(QuadroRpc.ConversaCmdResp(q.requestUuid, false, erro = "Agente parado")) }
            repo.enviarMensagem(conversa, "recusada")
            ponte.aoComando = { _, _ -> throw IllegalArgumentException("falha simulada") }
            repo.enviarMensagem(conversa, "exceção")
            val despachou = CompletableDeferred<String>()
            ponte.aoComando = { q, _ -> despachou.complete(q.requestUuid) }
            val envio = escopo.async { repo.enviarMensagem(conversa, "cancelada") }
            val uuid = withTimeout(2_000L) { despachou.await() }
            envio.cancelAndJoin()
            repo.selecionarWorkspace("ws-2")
            repo.abrirConversa(conversa)
            assertTrue(repo.fila.value.isEmpty())
            repo.selecionarWorkspace("ws-1")
            repo.abrirConversa(conversa)
            assertEquals(4, repo.fila.value.count { it.falhou })
            repo.encerrar()

            val lidaDoDisco = FilaTextoPendente(arquivo)
            val persistidas = lidaDoDisco.listar("ws-1", conversa)
            assertEquals(
                listOf(EstadoTextoPendente.NAO_ENVIADA, EstadoTextoPendente.NAO_ENVIADA,
                    EstadoTextoPendente.ENTREGA_INCERTA, EstadoTextoPendente.ENTREGA_INCERTA),
                persistidas.map { it.estado }
            )
            assertEquals(uuid, persistidas.last().requestUuid)
            val reaberto = repositorio(lidaDoDisco)
            try {
                assertTrue(reaberto.conectar())
                reaberto.abrirConversa(conversa)
                assertEquals(listOf("somente leitura", "recusada", "exceção", "cancelada"),
                    reaberto.fila.value.map { it.texto })
                // Perda da resposta em um reenvio de entrega incerta mantém a mesma chave.
                ponte.aoComando = { _, _ -> }
                reaberto.reenviarItemFalho(conversa, persistidas.last().id)
                assertEquals(uuid, lidaDoDisco.listar("ws-1", conversa).last().requestUuid)
                val geracoes = CopyOnWriteArrayList<Long>()
                ponte.aoComando = { q, p ->
                    assertEquals(uuid, q.requestUuid)
                    geracoes.add(q.geracaoEsperada)
                    val resp = if (q.geracaoEsperada == 1L) {
                        QuadroRpc.ConversaCmdResp(q.requestUuid, false, codigo = "geracao_divergente", novaGeracao = 2L)
                    } else QuadroRpc.ConversaCmdResp(q.requestUuid, true, duplicata = true)
                    p.emitir(resp)
                }
                reaberto.reenviarItemFalho(conversa, persistidas.last().id)
                assertEquals(listOf(1L, 2L), geracoes.toList())
                assertEquals(3, FilaTextoPendente(arquivo).listar("ws-1", conversa).size)
                val recusada = persistidas.single { it.texto == "recusada" }
                ponte.aoComando = { q, p ->
                    assertNotEquals(recusada.requestUuid, q.requestUuid)
                    p.emitir(QuadroRpc.ConversaCmdResp(q.requestUuid, true))
                }
                reaberto.reenviarItemFalho(conversa, recusada.id)
                assertEquals(2, FilaTextoPendente(arquivo).listar("ws-1", conversa).size)
            } finally {
                reaberto.encerrar()
            }
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `reabertura distingue texto interrompido antes e depois de despachar`() {
        val arquivo = File(temporarios.root, "interrompidos.json")
        val fila = FilaTextoPendente(arquivo)
        fila.incluir("ws-1", "conv", "antes", "primeira", 1L, "par")
        val depois = fila.incluir("ws-1", "conv", "depois", "segunda", 2L, "par")
        fila.alterar(depois.id) { it.copy(despachada = true) }

        val restauradas = FilaTextoPendente(arquivo).listar("ws-1", "conv")
        assertEquals(listOf(EstadoTextoPendente.NAO_ENVIADA, EstadoTextoPendente.ENTREGA_INCERTA),
            restauradas.map { it.estado })
    }

    @Test
    fun `reenvio de entrega incerta recusado com erro_ator ou duplicata com erro gera novo requestUuid`() =
        comRepo(timeoutMs = 120L) { repo, ponte, _ ->
            val conv = "conv-ativa"
            repo.abrirConversa(conv)

            for (duplicata in listOf(true, false)) {
                // 1) Envio sem resposta -> entra em ENTREGA_INCERTA preservando o requestUuid.
                ponte.aoComando = { _, _ -> }
                repo.enviarMensagem(conv, "mensagem erro_ator dup=$duplicata")
                val incerto = repo.fila.value.single { it.falhou }
                val uuidOriginal = incerto.requestUuid!!

                // 2) Reenvio recebe erro_ator (com ou sem duplicata) -> queima a chave (recusada = true).
                val recebidos = CopyOnWriteArrayList<String>()
                ponte.aoComando = { q, p ->
                    recebidos.add(q.requestUuid)
                    p.emitir(
                        QuadroRpc.ConversaCmdResp(
                            requestUuid = q.requestUuid,
                            ok = false,
                            codigo = "erro_ator",
                            erro = "ator indisponível",
                            duplicata = duplicata,
                        )
                    )
                }
                repo.reenviarItemFalho(conv, incerto.id)
                assertEquals(listOf(uuidOriginal), recebidos.toList())
                assertTrue(repo.fila.value.single().falhou)

                // 3) Próximo Reenviar gera novo requestUuid e entrega com sucesso.
                ponte.aoComando = { q, p ->
                    recebidos.add(q.requestUuid)
                    p.emitir(QuadroRpc.ConversaCmdResp(q.requestUuid, ok = true))
                }
                repo.reenviarItemFalho(conv, incerto.id)
                assertEquals(2, recebidos.size)
                assertNotEquals("Novo reenvio deve gerar novo requestUuid", uuidOriginal, recebidos[1])
                assertTrue(repo.fila.value.none { it.falhou })
            }
        }

    @Test
    fun `fila de texto com json corrompido isola arquivo e permite abrir conversa e enviar`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val arquivo = File(temporarios.root, "envios-texto.json").apply { writeText("{json corrompido!!!") }
        val ponte = PonteControlavel()
        val fila = FilaTextoPendente(arquivo)
        val repo = RpcCompanionRepository(ponte, escopo, "ws-1", "cel-1", timeoutMs = 500L, filaTexto = fila)
        try {
            assertTrue(repo.conectar())
            repo.abrirConversa("conv-ativa")
            assertTrue(repo.fila.value.isEmpty())
            assertFalse(arquivo.exists())
            assertTrue(File(temporarios.root, "envios-texto.json.corrompido").exists())

            ponte.aoComando = { q, p -> p.emitir(QuadroRpc.ConversaCmdResp(q.requestUuid, ok = true)) }
            repo.enviarMensagem("conv-ativa", "envio após recuperação")
            assertTrue(repo.fila.value.none { it.falhou })
            assertEquals(1, ponte.enviadas.count { it is QuadroRpc.ConversaCmd })
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    @Test
    fun `sincronizarAoVoltarAoPrimeiroPlano acorda sessao invalidada quando transporte esta conectado`() =
        comRepo(timeoutMs = 150L) { repo, ponte, _ ->
            // Simula sessão invalidada enquanto o transporte aparente ainda responde conectado.
            ponte.responderHello = false
            assertFalse(repo.conectar())
            assertFalse(repo.helloConfirmado.value)

            ponte.socketVivo = true
            ponte._conectado.value = true
            ponte.responderHello = true
            assertTrue(ponte.estaConectado())
            val hellosAntes = ponte.enviadas.count { it is QuadroRpc.CompanionHello }
            val reconexoesAntes = ponte.reconexoesTentadas.get()

            repo.sincronizarAoVoltarAoPrimeiroPlano()

            aguardar {
                repo.helloConfirmado.value &&
                    ponte.enviadas.count { it is QuadroRpc.CompanionHello } > hellosAntes &&
                    ponte.reconexoesTentadas.get() > reconexoesAntes
            }
        }

}
