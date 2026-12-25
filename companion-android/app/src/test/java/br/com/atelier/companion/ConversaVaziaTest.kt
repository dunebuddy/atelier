package br.com.atelier.companion

import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.PlanoItemWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.model.ConversaResumo
import br.com.atelier.companion.model.escolherConversa
import br.com.atelier.companion.platform.network.PonteTransporte
import br.com.atelier.companion.platform.network.RotaRede
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Workspace sem conversas / lista ainda carregando: nada pode lançar e o fluxo real deve assinar. */
class ConversaVaziaTest {
    private fun resumo(id: String) =
        ConversaResumo(id, "Conversa $id", "dev-arch", CapacidadesConversa(enviar = true))

    @Test
    fun `lista vazia nao seleciona nada`() {
        assertNull(escolherConversa(emptyList(), null))
        assertNull(escolherConversa(emptyList(), "conv-1"))
    }

    @Test
    fun `id ausente cai na primeira e id presente e respeitado`() {
        val lista = listOf(resumo("a"), resumo("b"))
        assertEquals("a", escolherConversa(lista, null)!!.id)
        assertEquals("a", escolherConversa(lista, "sumiu")!!.id)
        assertEquals("b", escolherConversa(lista, "b")!!.id)
    }

    @Test
    fun `lista que enche depois resolve a conversa antes inexistente`() {
        assertNull(escolherConversa(emptyList(), "b"))
        assertEquals("b", escolherConversa(listOf(resumo("a"), resumo("b")), "b")!!.id)
    }

    private class Ponte : PonteTransporte {
        val enviadas = CopyOnWriteArrayList<QuadroRpc>()
        val recebidas = MutableSharedFlow<String>(extraBufferCapacity = 64)
        var conversasDoPc: List<String> = emptyList()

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
                    is QuadroRpc.ConversaListarReq ->
                        QuadroRpc.ConversaListarResp(
                            q.requestUuid,
                            true,
                            conversasDoPc.map {
                                ConversaResumoWire(
                                    it,
                                    "Conversa $it",
                                    "dev-arch",
                                    1L,
                                    CapacidadesConversa(enviar = true),
                                )
                            },
                        )
                    is QuadroRpc.ConversaPlanoReq ->
                        QuadroRpc.ConversaPlanoResp(
                            q.requestUuid,
                            true,
                            listOf(PlanoItemWire("Etapa de ${q.conversaUuid}", concluido = true)),
                        )
                    else -> return true
                }
            recebidas.subscriptionCount.first { it > 0 }
            recebidas.emit(CodecQuadrosRpc.serializar(resposta))
            return true
        }

        override fun quadrosRecebidos(): Flow<String> = recebidas

        override suspend fun baixarCargaP0(
            workspaceId: String,
            caminho: String,
            aoProgredir: (Float) -> Unit,
        ) = true

        override suspend fun cancelarCargaP0() {}
    }

    private fun repo(ponte: Ponte, escopo: CoroutineScope): RpcCompanionRepository {
        var seq = 0
        return RpcCompanionRepository(
            ponte = ponte,
            escopo = escopo,
            workspaceId = "banc-1",
            deviceId = "cel-01",
            timeoutMs = 2_000L,
            gerarUuid = { "req-${++seq}" },
            agora = { 1_800_000_000L },
        )
    }

    @Test
    fun `conectar com workspace vazio deixa conexao ativa sem conversa e sem carregando`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = Ponte()
            val repo = repo(ponte, escopo)
            try {
                assertTrue(repo.conectar(RotaRede.LAN))
                assertTrue(repo.conversas.value.isEmpty())
                assertNull(repo.conversaAtiva.value)
                assertFalse(repo.carregandoConversas.value)
                assertTrue(repo.conexao.value != null)
                assertTrue(ponte.enviadas.none { it is QuadroRpc.ConversaAssinar })
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    @Test
    fun `lista que chega depois do conectar e assinada e traz o plano ao abrir a conversa`() =
        runBlocking {
            val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
            val ponte = Ponte()
            val repo = repo(ponte, escopo)
            try {
                assertTrue(repo.conectar(RotaRede.LAN))
                assertTrue(repo.conversas.value.isEmpty())

                ponte.conversasDoPc = listOf("atelier-1", "atelier-2")
                repo.recarregarConversas()
                assertEquals(listOf("atelier-1", "atelier-2"), repo.conversas.value.map { it.id })
                assertEquals("atelier-1", repo.conversaAtiva.value)

                // O que a tela faz ao resolver a conversa: assina e carrega o plano.
                repo.abrirConversa("atelier-1")
                assertTrue(
                    ponte.enviadas.any {
                        it is QuadroRpc.ConversaAssinar && it.conversaUuid == "atelier-1"
                    }
                )
                assertEquals(listOf("Etapa de atelier-1"), repo.plano.value.map { it.titulo })

                // Trocar de conversa: desassina a anterior, assina a nova e troca o plano.
                repo.abrirConversa("atelier-2")
                assertEquals("atelier-2", repo.conversaAtiva.value)
                assertTrue(
                    ponte.enviadas.any {
                        it is QuadroRpc.ConversaDesassinar && it.conversaUuid == "atelier-1"
                    }
                )
                assertTrue(
                    ponte.enviadas.any {
                        it is QuadroRpc.ConversaAssinar && it.conversaUuid == "atelier-2"
                    }
                )
                assertEquals(listOf("Etapa de atelier-2"), repo.plano.value.map { it.titulo })

                // Reabrir a mesma conversa não assina de novo.
                val assinaturas = ponte.enviadas.count { it is QuadroRpc.ConversaAssinar }
                repo.abrirConversa("atelier-2")
                assertEquals(assinaturas, ponte.enviadas.count { it is QuadroRpc.ConversaAssinar })
            } finally {
                repo.encerrar()
                escopo.cancel()
            }
        }

    @Test
    fun `conversa aberta permanece ativa mesmo quando nao consta na lista de sessoes vivas`() = runBlocking {
        val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        val ponte = Ponte()
        ponte.conversasDoPc = listOf("a", "b")
        val repo = repo(ponte, escopo)
        try {
            assertTrue(repo.conectar(RotaRede.LAN))
            repo.abrirConversa("b")
            ponte.conversasDoPc = listOf("c")
            repo.recarregarConversas()
            assertEquals("b", repo.conversaAtiva.value)
            ponte.conversasDoPc = emptyList()
            repo.recarregarConversas()
            assertEquals("b", repo.conversaAtiva.value)
        } finally {
            repo.encerrar()
            escopo.cancel()
        }
    }
}
