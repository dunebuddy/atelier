package br.com.atelier.companion

import br.com.atelier.companion.data.PreviewCompanionRepository
import br.com.atelier.companion.model.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.first
import org.junit.Assert.*
import org.junit.Test

class PreviewCompanionRepositoryTest {
    private val repo = PreviewCompanionRepository()

    @Test
    fun respostaResolveApenasAPergunta() = runBlocking {
        val pergunta = repo.pergunta.value
        repo.responderPergunta(pergunta.evento, pergunta.opcoes.first())
        assertEquals(
            listOf(TipoPendencia.PERMISSAO, TipoPendencia.AJUDA),
            repo.pendencias.value.map { it.tipo },
        )
    }

    @Test
    fun autorizaApenasUmaVez() = runBlocking {
        val cartao = repo.permissao.value
        repo.aprovarPermissao(cartao)
        repo.recusarPermissao(cartao)
        assertEquals("allow_once", repo.permissao.value.opcao)
        assertEquals(3, repo.plano.value.count { it.concluido })
        assertFalse(repo.pendencias.value.any { it.tipo == TipoPendencia.PERMISSAO })
    }

    @Test
    fun recusaSemAvancarPlano() = runBlocking {
        repo.recusarPermissao(repo.permissao.value)
        assertEquals("reject_once", repo.permissao.value.opcao)
        assertEquals(2, repo.plano.value.count { it.concluido })
    }

    @Test
    fun rejeitaComandoTrocadoEPermissaoExpirada() = runBlocking {
        var agora = 100L
        val local = PreviewCompanionRepository { agora }
        val cartao = local.permissao.value
        local.aprovarPermissao(cartao.copy(comando = "outro"))
        assertNull(local.permissao.value.opcao)
        agora = cartao.expiraEm
        local.aprovarPermissao(cartao)
        assertEquals("expirada", local.permissao.value.opcao)
    }

    @Test
    fun navegaSomenteNaRaizAutorizada() = runBlocking {
        assertEquals(3, repo.listarPasta("").count { it.pasta })
        assertTrue(repo.listarPasta("artefatos").any { it.caminho == "artefatos/custos.sql" })
        for (fora in listOf("..", "/", "artefatos/..", "../insumos", "insumos/../artefatos")) {
            assertTrue(repo.listarPasta(fora).isEmpty())
            assertNull(repo.abrirArquivo("$fora/custos.sql"))
        }
    }

    @Test
    fun temaInicialETroca() = runBlocking {
        assertEquals(Tema.ESCURO, repo.tema.value)
        repo.mudarTema(Tema.CLARO)
        assertEquals(Tema.CLARO, repo.tema.value)
        repo.mudarTema(Tema.SISTEMA)
        assertEquals(Tema.SISTEMA, repo.tema.value)
    }

    @Test
    fun cancelarTransferenciaPreservaProgresso() = runBlocking {
        val carga = launch(start = CoroutineStart.UNDISPATCHED) { repo.baixar("relatorio.pdf") }
        repo.cancelarTransferencia()
        carga.join()
        assertTrue(repo.transferencia.value!!.cancelada)
        assertEquals(0f, repo.transferencia.value!!.progresso)
    }

    @Test
    fun interromperTurnoImpedeNovosFragmentos() = runBlocking {
        val id = repo.conversas.value.first().id
        val envio =
            launch(start = CoroutineStart.UNDISPATCHED) { repo.enviarMensagem(id, "Resumo") }
        assertEquals(id, repo.emResposta.value)
        repo.pararTurno(id)
        val fim = repo.eventos.value
        envio.join()
        assertEquals(fim, repo.eventos.value)
        assertNull(repo.emResposta.value)
    }

    @Test
    fun ajudaSaiDaGavetaAoResponder() = runBlocking {
        repo.responderAjudaSwarm("arquitetura", "Mensal")
        assertEquals("Mensal", repo.mensagens.value.last().texto)
        assertFalse(repo.pendencias.value.any { it.tipo == TipoPendencia.AJUDA })
    }

    @Test
    fun diffConfereComTotais() = runBlocking {
        val arquivo = repo.alterados.value.single()
        val linhas = repo.abrirDiff(arquivo.caminho)!!.trechos.flatMap { it.linhas }
        assertEquals(arquivo.adicoes, linhas.count { it.startsWith("+") })
        assertEquals(arquivo.remocoes, linhas.count { it.startsWith("-") })
    }

    @Test
    fun expiraForaDaTelaSemDecisaoDoUsuario() = runBlocking {
        var agora = 10L
        val local = PreviewCompanionRepository { agora }
        local.parearDemo()
        agora += 301
        val observador = launch { local.observarValidade() }
        try {
            withTimeout(2000) {
                local.pendencias.first { lista ->
                    lista.none { it.tipo == TipoPendencia.PERMISSAO }
                }
            }
            assertEquals("expirada", local.permissao.value.opcao)
            assertEquals(2, local.plano.value.count { it.concluido })
        } finally {
            observador.cancelAndJoin()
        }
    }

    @Test
    fun conversaSemEnvioNaoAceitaTexto() = runBlocking {
        val leitura = repo.conversas.value.first { !it.capacidades.enviar }
        val antes = repo.eventos.value
        repo.enviarMensagem(leitura.id, "Texto")
        assertEquals(antes, repo.eventos.value)
    }
}
