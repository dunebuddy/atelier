package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AcaoConversaWire
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.MesaResumoWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.CapacidadesConversa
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
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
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
        var mesasNoPc: List<MesaResumoWire> =
            listOf(MesaResumoWire("geral", "Geral", aberta = true, ativa = true))

        var aoComando: (suspend (QuadroRpc.ConversaCmd, PonteControlavel) -> Unit)? = null
        var aoAssinar: (suspend (QuadroRpc.ConversaAssinar, PonteControlavel) -> Unit)? = null

        override fun estaConectado(): Boolean = _conectado.value && socketVivo

        override fun sinalizarDesconectado() {
            desconexoesSinalizadas.incrementAndGet()
            socketVivo = false
            _conectado.value = false
        }

        override suspend fun reconectar(rota: RotaRede): Boolean {
            reconexoesTentadas.incrementAndGet()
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
                is QuadroRpc.CompanionHello ->
                    emitir(
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = "dev-pc",
                            mandatarioNome = "PC",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("ws-1"),
                            capacidades = listOf("mesas_v2", "documento_listar"),
                        )
                    )
                is QuadroRpc.ConversaListarReq ->
                    if (responderListagens) {
                        emitir(QuadroRpc.ConversaListarResp(q.requestUuid, true, conversasNoPc))
                    }
                is QuadroRpc.CompanionMesasListarReq ->
                    if (responderListagens) {
                        emitir(QuadroRpc.CompanionMesasListarResp(q.requestUuid, true, mesasNoPc))
                    }
                is QuadroRpc.ConversaPlanoReq ->
                    emitir(QuadroRpc.ConversaPlanoResp(q.requestUuid, true))
                is QuadroRpc.ConversaAssinar -> aoAssinar?.invoke(q, this)
                is QuadroRpc.ConversaCmd -> aoComando?.invoke(q, this)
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
        bloco: suspend (RpcCompanionRepository, PonteControlavel, CoroutineScope) -> Unit,
    ) = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteControlavel()
        var seq = 0
        val repo =
            RpcCompanionRepository(
                ponte = ponte,
                escopo = escopo,
                workspaceId = "ws-1",
                deviceId = "cel-1",
                timeoutMs = timeoutMs,
                gerarUuid = { "req-${++seq}" },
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
                "Deve forçar re-assinatura mesmo com assinadaId == conversa",
                ponte.enviadas.count { it is QuadroRpc.ConversaAssinar } > assinarAntes,
            )
            assertEquals(docGatilhoAntes + 1L, repo.gatilhoRefreshDocumento.value)
            assertEquals(listOf("geral", "item:99"), repo.mesas.value.map { it.chave })
        }

    @Test
    fun `sincronizarAoVoltarAoPrimeiroPlano detecta queda silenciosa e dispara reconexao`() =
        comRepo(timeoutMs = 150L) { repo, ponte, _ ->
            // Canal aparenta conectado, mas o servidor parou de responder (queda silenciosa).
            ponte.responderListagens = false
            repo.sincronizarAoVoltarAoPrimeiroPlano()

            assertEquals(1, ponte.desconexoesSinalizadas.get())
            aguardar { repo.conexao.value?.reconectando == true }

            // Restaura respostas: reconexão imediata recupera a sessão.
            ponte.responderListagens = true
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
}
