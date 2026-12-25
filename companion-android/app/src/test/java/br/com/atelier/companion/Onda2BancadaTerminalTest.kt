package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AbaMesaWire
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.MesaResumoWire
import br.com.atelier.companion.data.wire.NotaDocWire
import br.com.atelier.companion.data.wire.PropriedadeDocWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.data.wire.TerminalResumoWire
import br.com.atelier.companion.model.AnsiTerminal
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import java.util.Base64
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class Onda2BancadaTerminalTest {

    // ---------- AnsiTerminal ----------

    @Test
    fun `AnsiTerminal remove sequencias CSI, cores, OSC, charset e escapes curtos`() {
        val entrada =
            "\u001b]0;bash - ~/atelier\u0007" +
                "\u001b]2;titulo ST\u001b\\" +
                "\u001b(B\u001b[1;32mOK\u001b[0m: \u001b[?25hpronto\u001b=\r\n"
        val saida = AnsiTerminal.aplicar("", entrada)
        assertEquals("OK: pronto\n", saida)
    }

    @Test
    fun `AnsiTerminal trata crlf, cr isolado sobrescrevendo linha e backspace sem cruzar quebra`() {
        var buf = AnsiTerminal.aplicar("", "linha 1\r\nbaixando 10%")
        assertEquals("linha 1\nbaixando 10%", buf)

        buf = AnsiTerminal.aplicar(buf, "\rbaixando 50%\rpronto!")
        assertEquals("linha 1\npronto!", buf)

        buf = AnsiTerminal.aplicar(buf, "\b\b\bOK\n")
        assertEquals("linha 1\npronOK\n", buf)

        // Backspace logo após \n não apaga a linha anterior
        buf = AnsiTerminal.aplicar(buf, "\b\babc\b!")
        assertEquals("linha 1\npronOK\nab!", buf)
    }

    @Test
    fun `AnsiTerminal aplica teto de buffer preservando linhas mais recentes`() {
        val linhas = (1..200).joinToString("\n") { "linha-${it.toString().padStart(4, '0')}" } + "\n"
        val limitado = AnsiTerminal.aplicar("", linhas, limite = 256)
        assertTrue("Tamanho deve respeitar o teto", limitado.length <= 256)
        assertTrue("Deve preservar o fim mais recente", limitado.endsWith("linha-0200\n"))
        assertFalse("Deve descartar linhas mais antigas", limitado.contains("linha-0001"))
    }

    // ---------- RpcCompanionRepository: Bancadas, Documento e Terminal ----------

    private class PonteOnda2 : PonteTransporte {
        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 64)
        var manipulador: (suspend (QuadroRpc, PonteOnda2) -> Unit)? = null
        var proximoPc: String = "pc-1"

        override suspend fun reconectar(rota: RotaRede) = true

        override suspend fun conectarNoPar(deviceId: String): Boolean {
            proximoPc = deviceId
            return true
        }

        override suspend fun enviarQuadro(json: String): Boolean {
            val q = CodecQuadrosRpc.desserializar(json)
            enviadas.add(q)
            manipulador?.invoke(q, this)
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        suspend fun injetar(quadro: QuadroRpc) {
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(quadro))
        }

        override suspend fun baixarCargaP0(
            workspaceId: String,
            caminho: String,
            aoProgredir: (Float) -> Unit,
        ) = true

        override suspend fun cancelarCargaP0() {}
    }

    private fun criarRepo(ponte: PonteOnda2, escopo: CoroutineScope): RpcCompanionRepository {
        var seq = 0
        return RpcCompanionRepository(
            ponte = ponte,
            escopo = escopo,
            workspaceId = "ws-1",
            deviceId = "cel-1",
            timeoutMs = 2_000L,
            gerarUuid = { "req-${++seq}" },
            agora = { 1_800_000_000L },
        )
    }

    @Test
    fun `atualizarMesas, selecionarMesa, carregarDocumento e fluxo completo de terminal PTY`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = PonteOnda2()
            val b64Enc = Base64.getEncoder()

            val mesasWs1 =
                listOf(
                    MesaResumoWire(
                        chave = "item:42",
                        titulo = "Atelier Multi-dispositivo",
                        documentoCodigo = "4bbbee3",
                        documentoTipo = "Horizonte",
                        aberta = true,
                        ativa = true,
                        conversasAtivas = 1,
                        totalConversas = 2,
                        pendencias = 1,
                        terminaisAtivos = 1,
                        abas =
                            listOf(
                                AbaMesaWire("documento", "Atelier Multi-dispositivo", "4bbbee3"),
                                AbaMesaWire("conversa", "Onda 2B", "conv-1", ativa = true),
                            ),
                    ),
                    MesaResumoWire(
                        chave = "geral",
                        titulo = "Geral",
                        aberta = true,
                        ativa = false,
                        conversasAtivas = 0,
                        totalConversas = 1,
                    ),
                )

            ponte.manipulador = { q, fake ->
                when (q) {
                    is QuadroRpc.CompanionHello ->
                        fake.injetar(
                            QuadroRpc.CompanionHelloResp(
                                ok = true,
                                mandatarioDeviceId = fake.proximoPc,
                                mandatarioNome = "Arch",
                                rota = "LAN",
                                vigenciaAte = 1_900_000_000L,
                                workspacesAutorizados = listOf("ws-1", "ws-2"),
                            )
                        )
                    is QuadroRpc.ConversaListarReq ->
                        fake.injetar(
                            QuadroRpc.ConversaListarResp(
                                q.requestUuid,
                                true,
                                listOf(
                                    ConversaResumoWire(
                                        "conv-1",
                                        "Onda 2B",
                                        "pc-1",
                                        1L,
                                        CapacidadesConversa(enviar = true),
                                        mesaChave = "item:42",
                                        documentoCodigo = "4bbbee3",
                                        documentoTitulo = "Atelier Multi-dispositivo",
                                    )
                                ),
                            )
                        )
                    is QuadroRpc.CompanionMesasListarReq ->
                        fake.injetar(
                            QuadroRpc.CompanionMesasListarResp(
                                q.requestUuid,
                                true,
                                if (q.workspaceId == "ws-1") mesasWs1 else emptyList(),
                            )
                        )
                    is QuadroRpc.CompanionDocumentoLerReq ->
                        fake.injetar(
                            QuadroRpc.CompanionDocumentoLerResp(
                                requestUuid = q.requestUuid,
                                ok = true,
                                codigo = q.codigo,
                                titulo = "Atelier Multi-dispositivo",
                                tipoDoc = "Horizonte",
                                propriedades = listOf(PropriedadeDocWire(1, "Status", "selecao", "Fazendo")),
                                corpo = "# Plano\n\nTudo rodando.",
                                atualizadoEm = "2026-12-23",
                                notas = listOf(NotaDocWire(1, "Nota inicial", "Paulo", "Hoje")),
                            )
                        )
                    is QuadroRpc.CompanionTerminalListarReq ->
                        fake.injetar(
                            QuadroRpc.CompanionTerminalListarResp(
                                q.requestUuid,
                                true,
                                if (q.mesaChave == "item:42") {
                                    listOf(TerminalResumoWire("term-1", "item:42", "bash · wt", "itens/4bbbee3"))
                                } else emptyList(),
                            )
                        )
                    is QuadroRpc.CompanionTerminalAbrirReq ->
                        fake.injetar(
                            QuadroRpc.CompanionTerminalAbrirResp(
                                q.requestUuid,
                                true,
                                TerminalResumoWire(
                                    "term-novo",
                                    q.mesaChave,
                                    "bash 2",
                                    "itens/4bbbee3",
                                    criadoPorCompanion = true,
                                ),
                            )
                        )
                    is QuadroRpc.CompanionTerminalEscreverReq ->
                        fake.injetar(QuadroRpc.CompanionTerminalEscreverResp(q.requestUuid, true))
                    is QuadroRpc.CompanionTerminalFecharReq ->
                        fake.injetar(QuadroRpc.CompanionTerminalFecharResp(q.requestUuid, true))
                    else -> {}
                }
            }

            val repo = criarRepo(ponte, escopo)
            try {
                assertTrue(repo.conectar(RotaRede.LAN))
                withTimeout(2_000L) { repo.mesas.first { it.size == 2 } }
                assertEquals("item:42", repo.mesaAtiva.value)

                // A aba dispara a leitura do documento. A seleção só atualiza os terminais.
                repo.selecionarMesa("item:42")
                assertTrue(ponte.enviadas.none { it is QuadroRpc.CompanionDocumentoLerReq })
                repo.carregarDocumento("4bbbee3")
                val documento = repo.documentos.value.getValue("4bbbee3")
                withTimeout(2_000L) { repo.terminais.first { it.any { t -> t.terminalId == "term-1" } } }
                assertEquals("Atelier Multi-dispositivo", documento.titulo)
                assertEquals("Fazendo", documento.propriedades.single().valor)
                assertEquals(1, documento.notas.size)

                // abrirTerminal cria e assina o novo terminal
                repo.abrirTerminal("item:42", cols = 90, rows = 30)
                assertEquals("term-novo", repo.terminalAtivo.value)
                assertTrue(
                    ponte.enviadas.any {
                        it is QuadroRpc.CompanionTerminalAssinar && it.terminalId == "term-novo"
                    }
                )

                // CompanionTerminalSaida de outro terminal é ignorada; a do ativo limpa ANSI e acumula
                ponte.injetar(
                    QuadroRpc.CompanionTerminalSaida(
                        "ws-1",
                        "term-outro",
                        b64Enc.encodeToString("ignorar".toByteArray()),
                        encerrado = false,
                    )
                )
                ponte.injetar(
                    QuadroRpc.CompanionTerminalSaida(
                        "ws-1",
                        "term-novo",
                        b64Enc.encodeToString("\u001b[32m$ echo oi\u001b[0m\r\noi\r\n".toByteArray()),
                        encerrado = false,
                    )
                )
                withTimeout(2_000L) { repo.saidaTerminal.first { it.contains("oi\n") } }
                assertEquals("$ echo oi\noi\n", repo.saidaTerminal.value)
                assertFalse(repo.terminalEncerrado.value)

                // escreverTerminal envia dados em base64 e redimensionarTerminal envia quadro
                repo.escreverTerminal("pwd\r".toByteArray())
                repo.redimensionarTerminal(110, 35)
                val escrita =
                    ponte.enviadas.filterIsInstance<QuadroRpc.CompanionTerminalEscreverReq>().single()
                assertEquals("term-novo", escrita.terminalId)
                assertEquals("pwd\r", String(Base64.getDecoder().decode(escrita.dadosB64)))
                assertTrue(
                    ponte.enviadas.any {
                        it is QuadroRpc.CompanionTerminalRedimensionar &&
                            it.terminalId == "term-novo" &&
                            it.cols == 110 &&
                            it.rows == 35
                    }
                )

                // encerrado=true sinaliza fim de sessão
                ponte.injetar(
                    QuadroRpc.CompanionTerminalSaida("ws-1", "term-novo", "", encerrado = true)
                )
                withTimeout(2_000L) { repo.terminalEncerrado.first { it } }

                // Trocar para bancada Geral desassina terminal anterior e preserva o documento
                repo.selecionarMesa("geral")
                assertEquals("geral", repo.mesaAtiva.value)
                assertNull(repo.terminalAtivo.value)
                assertEquals("", repo.saidaTerminal.value)
                assertEquals(documento, repo.documentos.value["4bbbee3"])
                assertTrue(
                    ponte.enviadas.any {
                        it is QuadroRpc.CompanionTerminalDesassinar && it.terminalId == "term-novo"
                    }
                )

                // Reabre e fecha terminal
                repo.abrirTerminal("geral")
                assertEquals("term-novo", repo.terminalAtivo.value)
                repo.fecharTerminal("term-novo")
                assertNull(repo.terminalAtivo.value)
                assertTrue(repo.terminais.value.none { it.terminalId == "term-novo" })
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    @Test
    fun `trocar de Workspace e trocar de PC limpa bancadas, documento e terminal`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = PonteOnda2()
        ponte.manipulador = { q, fake ->
            when (q) {
                is QuadroRpc.CompanionHello ->
                    fake.injetar(
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = fake.proximoPc,
                            mandatarioNome = if (fake.proximoPc == "pc-2") "Notebook" else "Arch",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("ws-1", "ws-2"),
                        )
                    )
                is QuadroRpc.ConversaListarReq ->
                    fake.injetar(QuadroRpc.ConversaListarResp(q.requestUuid, true, emptyList()))
                is QuadroRpc.SwarmCanaisListarReq ->
                    fake.injetar(QuadroRpc.SwarmCanaisListarResp(q.requestUuid, true, emptyList()))
                is QuadroRpc.CompanionMesasListarReq ->
                    fake.injetar(
                        QuadroRpc.CompanionMesasListarResp(
                            q.requestUuid,
                            true,
                            if (q.workspaceId == "ws-1" && fake.proximoPc == "pc-1") {
                                listOf(
                                    MesaResumoWire(
                                        chave = "item:1",
                                        titulo = "Doc 1",
                                        documentoCodigo = "abc1234",
                                        aberta = true,
                                        ativa = true,
                                    )
                                )
                            } else emptyList(),
                        )
                    )
                is QuadroRpc.CompanionDocumentoLerReq ->
                    fake.injetar(
                        QuadroRpc.CompanionDocumentoLerResp(
                            requestUuid = q.requestUuid,
                            ok = true,
                            codigo = q.codigo,
                            titulo = "Doc 1",
                            corpo = "Corpo",
                        )
                    )
                is QuadroRpc.CompanionTerminalListarReq ->
                    fake.injetar(QuadroRpc.CompanionTerminalListarResp(q.requestUuid, true, emptyList()))
                is QuadroRpc.CompanionTerminalAbrirReq ->
                    fake.injetar(
                        QuadroRpc.CompanionTerminalAbrirResp(
                            q.requestUuid,
                            true,
                            TerminalResumoWire("term-ws1", q.mesaChave, "bash", "."),
                        )
                    )
                else -> {}
            }
        }

        val repo = criarRepo(ponte, escopo)
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            withTimeout(2_000L) { repo.mesas.first { it.size == 1 } }
            repo.carregarDocumento("abc1234")
            repo.abrirTerminal("item:1")
            ponte.injetar(
                QuadroRpc.CompanionTerminalSaida(
                    "ws-1",
                    "term-ws1",
                    Base64.getEncoder().encodeToString("hello\n".toByteArray()),
                    encerrado = false,
                )
            )
            withTimeout(2_000L) { repo.saidaTerminal.first { it.contains("hello") } }
            assertNotNull(repo.documentos.value["abc1234"])
            assertEquals("term-ws1", repo.terminalAtivo.value)

            // Troca de Workspace limpa tudo e desassina o terminal do workspace anterior
            repo.selecionarWorkspace("ws-2")
            delay(100)
            assertEquals("ws-2", repo.workspaceAtivo.value)
            assertTrue(repo.mesas.value.isEmpty())
            assertNull(repo.mesaAtiva.value)
            assertTrue(repo.documentos.value.isEmpty())
            assertTrue(repo.terminais.value.isEmpty())
            assertNull(repo.terminalAtivo.value)
            assertEquals("", repo.saidaTerminal.value)
            assertFalse(repo.terminalEncerrado.value)
            assertTrue(
                ponte.enviadas.any {
                    it is QuadroRpc.CompanionTerminalDesassinar &&
                        it.workspaceId == "ws-1" &&
                        it.terminalId == "term-ws1"
                }
            )

            // Troca de PC também limpa estado e reconecta sem resíduos
            repo.conectarNoPc("pc-2")
            delay(100)
            assertEquals("pc-2", repo.conexao.value!!.mandatario.deviceId)
            assertTrue(repo.mesas.value.isEmpty())
            assertNull(repo.mesaAtiva.value)
            assertTrue(repo.documentos.value.isEmpty())
            assertNull(repo.terminalAtivo.value)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }
}
