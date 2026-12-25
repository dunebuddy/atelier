package br.com.atelier.companion

import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ProjecaoConversa
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import java.util.TreeMap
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
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Modelo efêmero + lazy: o snapshot traz só a última página (`seq` esparso), as anteriores vêm sob
 * demanda (`conversa_historico_req/resp`) e trocar de conversa esvazia a RAM.
 */
class ConversaLazyTest {
    private val conv = "conv-1"

    private fun quadro(conversa: String, evento: String): String =
        """{"tipo":"conversa_streaming","bancada_id":"banc-1","conversa_uuid":"$conversa","mandatario_geracao":1,"evento":$evento}"""

    private fun evento(seq: Int) =
        """{"seq":$seq,"tipo":"${if (seq % 2 == 0) "usuario" else "texto"}","texto":"m$seq"}"""

    private fun snapshot2840(temMais: Boolean = true) =
        """{"op":"tudo","trabalhando":false,"tem_mais":$temMais,"primeiro_seq":2840,
           "eventos":[${(2840..2850).joinToString(",") { evento(it) }}]}"""

    // ---- codec ----

    @Test
    fun `codec ConversaHistoricoReq no contrato do servidor`() {
        val q = QuadroRpc.ConversaHistoricoReq("r1", "b1", "c1", antesDe = 2840, limite = 15)
        val obj = JSONObject(CodecQuadrosRpc.serializar(q))
        assertEquals("conversa_historico_req", obj.getString("tipo"))
        assertEquals("r1", obj.getString("request_uuid"))
        assertEquals("b1", obj.getString("bancada_id"))
        assertEquals("c1", obj.getString("conversa_uuid"))
        assertEquals(2840L, obj.getLong("antes_de"))
        assertEquals(15, obj.getInt("limite"))
        assertEquals(q, CodecQuadrosRpc.desserializar(obj.toString()))
    }

    @Test
    fun `codec ConversaHistoricoResp no contrato do servidor`() {
        val json =
            """{"tipo":"conversa_historico_resp","request_uuid":"r1","ok":true,"erro":null,
               "conversa_uuid":"c1","eventos":[{"seq":2810,"tipo":"usuario","texto":"oi"}],
               "tem_mais":true,"primeiro_seq":2810}"""
        val q = CodecQuadrosRpc.desserializar(json) as QuadroRpc.ConversaHistoricoResp
        assertTrue(q.ok)
        assertNull(q.erro)
        assertEquals("c1", q.conversaUuid)
        assertTrue(q.temMais)
        assertEquals(2810L, q.primeiroSeq)
        val evs = JSONArray(q.eventosJson)
        assertEquals(1, evs.length())
        assertEquals(2810, evs.getJSONObject(0).getInt("seq"))

        val volta = JSONObject(CodecQuadrosRpc.serializar(q))
        assertEquals("conversa_historico_resp", volta.getString("tipo"))
        assertTrue(volta.isNull("erro"))
        assertEquals(2810L, volta.getLong("primeiro_seq"))
        assertTrue(volta.getBoolean("tem_mais"))
        assertEquals(q, CodecQuadrosRpcRoundTrip.ida(volta.toString()))
    }

    @Test
    fun `codec ConversaHistoricoResp de erro`() {
        val q =
            CodecQuadrosRpc.desserializar(
                """{"tipo":"conversa_historico_resp","request_uuid":"r2","ok":false,"erro":"conversa_inexistente"}"""
            ) as QuadroRpc.ConversaHistoricoResp
        assertFalse(q.ok)
        assertEquals("conversa_inexistente", q.erro)
        assertFalse(q.temMais)
        assertNull(q.primeiroSeq)
        assertEquals("[]", q.eventosJson)
    }

    // ---- projeção com seq esparso ----

    @Test
    fun `projecao usa o seq real como evento`() {
        val mapa = TreeMap<Int, JSONObject>()
        for (s in 2840..2843) mapa[s] = JSONObject(evento(s))
        val msgs = ProjecaoConversa.projetar(conv, mapa)
        assertEquals(listOf(2840L, 2841L, 2842L, 2843L), msgs.map { it.evento })
    }

    @Test
    fun `pergunta aberta usa o seq real`() {
        val mapa = TreeMap<Int, JSONObject>()
        mapa[2900] = JSONObject("""{"tipo":"texto","texto":"x"}""")
        mapa[2905] = JSONObject("""{"tipo":"pergunta","spec":{"pergunta":"Vai?","opcoes":["Sim"]},"resposta":null}""")
        val (i, cartao) = ProjecaoConversa.perguntaAberta(conv, mapa)!!
        assertEquals(2905, i)
        assertEquals(2905L, cartao.evento)
    }

    // ---- repositório ----

    private class Ponte : PonteTransporte {
        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 256)
        @Volatile var paginaAnterior: (QuadroRpc.ConversaHistoricoReq) -> QuadroRpc.ConversaHistoricoResp =
            { QuadroRpc.ConversaHistoricoResp(it.requestUuid, false, "sem pagina") }

        override suspend fun reconectar(rota: RotaRede) = true

        override suspend fun enviarQuadro(json: String): Boolean {
            val q = CodecQuadrosRpc.desserializar(json)
            enviadas.add(q)
            val resposta: QuadroRpc =
                when (q) {
                    is QuadroRpc.CompanionHello ->
                        QuadroRpc.CompanionHelloResp(
                            ok = true,
                            mandatarioDeviceId = "dev-arch",
                            mandatarioNome = "Arch",
                            rota = "LAN",
                            vigenciaAte = 1_900_000_000L,
                            workspacesAutorizados = listOf("banc-1"),
                        )
                    is QuadroRpc.ConversaListarReq -> QuadroRpc.ConversaListarResp(q.requestUuid, true, emptyList())
                    is QuadroRpc.ConversaPlanoReq -> QuadroRpc.ConversaPlanoResp(q.requestUuid, true)
                    is QuadroRpc.ConversaHistoricoReq -> paginaAnterior(q)
                    else -> return true
                }
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(resposta))
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        override suspend fun baixarCargaP0(workspaceId: String, caminho: String, aoProgredir: (Float) -> Unit) = true

        override suspend fun cancelarCargaP0() {}
    }

    private suspend fun aguardar(condicao: () -> Boolean) =
        withTimeout(3_000L) { while (!condicao()) delay(10) }

    private fun comRepo(bloco: suspend (RpcCompanionRepository, Ponte) -> Unit) = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = Ponte()
        var n = 0
        val repo =
            RpcCompanionRepository(
                ponte = ponte,
                escopo = escopo,
                workspaceId = "banc-1",
                deviceId = "cel-01",
                timeoutMs = 2_000L,
                gerarUuid = { "req-${++n}" },
                agora = { 1_800_000_000L },
            )
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            ponte.recebidas.subscriptionCount.first { it > 0 }
            bloco(repo, ponte)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }

    private fun pagina(de: Int, ate: Int, temMais: Boolean, primeiro: Long?) =
        { r: QuadroRpc.ConversaHistoricoReq ->
            QuadroRpc.ConversaHistoricoResp(
                requestUuid = r.requestUuid,
                ok = true,
                conversaUuid = r.conversaUuid,
                eventosJson = JSONArray((de..ate).map { JSONObject(evento(it)) }).toString(),
                temMais = temMais,
                primeiroSeq = primeiro,
            )
        }

    @Test
    fun `snapshot esparso guarda seq real, tem_mais e primeiro_seq`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        ponte.recebidas.emit(quadro(conv, snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        assertEquals((2840L..2850L).toList(), repo.eventos.value.map { it.evento })
        assertTrue(repo.temMaisAnteriores.value)
        assertFalse(repo.carregandoAnteriores.value)
    }

    @Test
    fun `carregarAnteriores envia antes_de 2840 e mescla 2820 a 2839 em ordem sem duplicar`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        ponte.recebidas.emit(quadro(conv, snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        // a página repete o 2840 de propósito: não pode duplicar
        ponte.paginaAnterior = pagina(2820, 2840, temMais = true, primeiro = 2820)

        repo.carregarAnteriores(conv)

        val req = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaHistoricoReq>().single()
        assertEquals(2840L, req.antesDe)
        assertEquals(conv, req.conversaUuid)
        assertEquals(15, req.limite)
        val ids = repo.eventos.value.map { it.evento }
        assertEquals((2820L..2850L).toList(), ids)
        assertEquals(ids.distinct(), ids)
        assertTrue(repo.temMaisAnteriores.value)
        assertFalse(repo.carregandoAnteriores.value)

        // a próxima página parte do novo menor seq e, sem mais, desliga a flag
        ponte.paginaAnterior = pagina(2800, 2819, temMais = false, primeiro = 2800)
        repo.carregarAnteriores(conv)
        val reqs = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaHistoricoReq>()
        assertEquals(2820L, reqs.last().antesDe)
        assertEquals(2800L, repo.eventos.value.first().evento)
        assertFalse(repo.temMaisAnteriores.value)

        // sem mais páginas: não pergunta de novo
        repo.carregarAnteriores(conv)
        assertEquals(2, ponte.enviadas.filterIsInstance<QuadroRpc.ConversaHistoricoReq>().size)
    }

    @Test
    fun `pergunta aberta antiga no seq 0 nao faz o cursor recuar para 0`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        val snap =
            """{"op":"tudo","trabalhando":false,"tem_mais":true,"primeiro_seq":2840,
               "eventos":[{"seq":0,"tipo":"pergunta","spec":{"pergunta":"Vai?","opcoes":["Sim"]},"resposta":null},
               ${(2840..2850).joinToString(",") { evento(it) }}]}"""
        ponte.recebidas.emit(quadro(conv, snap))
        aguardar { repo.eventos.value.any { it.evento == 2850L } }

        ponte.paginaAnterior = pagina(2820, 2839, temMais = true, primeiro = 2820)
        repo.carregarAnteriores(conv)
        ponte.paginaAnterior = pagina(2800, 2819, temMais = false, primeiro = 2800)
        repo.carregarAnteriores(conv)

        val reqs = ponte.enviadas.filterIsInstance<QuadroRpc.ConversaHistoricoReq>()
        assertEquals(listOf(2840L, 2820L), reqs.map { it.antesDe })
        val ids = repo.eventos.value.map { it.evento }
        // a pergunta aberta (seq 0) vira cartão, não mensagem; o miolo 1..2799 nunca é pulado nem inventado
        assertEquals((2800L..2850L).toList(), ids)
        assertEquals(0L, repo.pergunta.value.evento)
        assertEquals(ids.distinct(), ids)
        assertFalse(repo.temMaisAnteriores.value)
    }

    @Test
    fun `erro na pagina pausa o auto carregamento e a tentativa manual reabilita`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        ponte.recebidas.emit(quadro(conv, snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        assertFalse(repo.erroAnteriores.value)

        repo.carregarAnteriores(conv) // ponte responde ok=false
        assertTrue(repo.erroAnteriores.value)
        assertTrue(repo.temMaisAnteriores.value) // botão manual segue visível
        assertFalse(repo.carregandoAnteriores.value)

        ponte.paginaAnterior = pagina(2820, 2839, temMais = true, primeiro = 2820)
        repo.carregarAnteriores(conv) // toque manual
        assertFalse(repo.erroAnteriores.value)
        assertEquals(2820L, repo.eventos.value.first().evento)
    }

    @Test
    fun `trocar de conversa limpa erroAnteriores`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        ponte.recebidas.emit(quadro(conv, snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        repo.carregarAnteriores(conv)
        assertTrue(repo.erroAnteriores.value)
        repo.abrirConversa("conv-2")
        assertFalse(repo.erroAnteriores.value)
    }

    @Test
    fun `pergunta aberta antiga vence pergunta recente ja respondida`() {
        val mapa = TreeMap<Int, JSONObject>()
        mapa[10] = JSONObject("""{"tipo":"pergunta","spec":{"pergunta":"Antiga?","opcoes":["Sim"]},"resposta":null}""")
        mapa[2850] = JSONObject("""{"tipo":"pergunta","spec":{"pergunta":"Nova?","opcoes":["Sim"]},"resposta":"Sim"}""")
        val (i, cartao) = ProjecaoConversa.perguntaAberta(conv, mapa)!!
        assertEquals(10, i)
        assertEquals(10L, cartao.evento)
    }

    @Test
    fun `pagina com erro mantem o fio e libera o carregando`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        ponte.recebidas.emit(quadro(conv, snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        repo.carregarAnteriores(conv)
        assertEquals(11, repo.eventos.value.size)
        assertTrue(repo.temMaisAnteriores.value)
        assertFalse(repo.carregandoAnteriores.value)
        assertEquals("conversa_historico_erro", repo.ultimoErroRpc.value?.codigo)
    }

    @Test
    fun `delta ev com i 2851 entra direto sem pedir snapshot`() = comRepo { repo, ponte ->
        repo.abrirConversa(conv)
        ponte.recebidas.emit(quadro(conv, snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        val assinaturasAntes = ponte.enviadas.count { it is QuadroRpc.ConversaAssinar }

        ponte.recebidas.emit(quadro(conv, """{"op":"ev","i":2851,"ev":{"tipo":"texto","texto":"novo"}}"""))
        aguardar { repo.eventos.value.size == 12 }

        assertEquals(2851L, repo.eventos.value.last().evento)
        assertEquals("novo", repo.eventos.value.last().texto)
        assertEquals(assinaturasAntes, ponte.enviadas.count { it is QuadroRpc.ConversaAssinar })
        assertEquals(2840L, repo.eventos.value.first().evento) // 0..2839 nunca foram para a RAM
    }

    @Test
    fun `trocar de conversa limpa da RAM os eventos e a paginacao da anterior`() = comRepo { repo, ponte ->
        repo.abrirConversa("conv-1")
        ponte.recebidas.emit(quadro("conv-1", snapshot2840()))
        aguardar { repo.eventos.value.size == 11 }
        assertTrue(repo.temMaisAnteriores.value)

        repo.abrirConversa("conv-2")

        assertTrue(repo.eventos.value.none { it.conversa == "conv-1" })
        assertTrue(repo.eventos.value.isEmpty())
        assertFalse(repo.temMaisAnteriores.value)
        assertFalse(repo.carregandoAnteriores.value)
        // um retardatário de conv-1 não volta para a RAM
        ponte.recebidas.emit(quadro("conv-1", """{"op":"ev","i":2851,"ev":{"tipo":"texto","texto":"tarde"}}"""))
        delay(150)
        assertTrue(repo.eventos.value.isEmpty())
        // e pedir página da conversa antiga não faz nada
        repo.carregarAnteriores("conv-1")
        assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaHistoricoReq })

        ponte.recebidas.emit(quadro("conv-2", """{"op":"tudo","tem_mais":false,"eventos":[{"seq":10,"tipo":"texto","texto":"dois"}]}"""))
        aguardar { repo.eventos.value.size == 1 }
        assertEquals("conv-2", repo.eventos.value.single().conversa)
        assertEquals(10L, repo.eventos.value.single().evento)
        assertFalse(repo.temMaisAnteriores.value)
    }
}

private object CodecQuadrosRpcRoundTrip {
    fun ida(json: String): QuadroRpc = CodecQuadrosRpc.desserializar(json)
}
