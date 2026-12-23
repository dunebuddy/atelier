package br.com.atelier.companion

import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.EstadoPareamento
import br.com.atelier.companion.platform.network.GerenciadorTransporte
import br.com.atelier.companion.platform.network.PonteTransporteUniFfi
import br.com.atelier.companion.platform.network.ResultadoPareamento
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Orquestração do modo real de ponta a ponta (ponte + repositório RPC) sobre um nativo falso. */
class GerenciadorTransporteTest {
    private val nativo = NativoFalso()
    private val cifra = CifraFalsa()
    private val armazem = ArmazemMemoria()
    private val cofre = CofreEstadoTransporte(cifra, armazem)
    private val escopo = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val salvos = mutableListOf<Pair<String, ByteArray>>()

    @After fun fechar() = escopo.cancel()

    private fun gerenciador() =
        GerenciadorTransporte(
            cofre = cofre,
            nomeDispositivo = "Pixel 7",
            criarNativo = { nativo },
            criarPonte = { n ->
                PonteTransporteUniFfi(
                    n,
                    cofre,
                    "Pixel 7",
                    esperaEscutaMs = 20,
                    pausaAposErroMs = 5,
                    salvarArquivo = { c, d -> salvos += c to d },
                )
            },
            criarRepositorio = { ponte, deviceId ->
                RpcCompanionRepository(ponte, escopo, "", deviceId, timeoutMs = 3_000)
            },
        )

    @Test
    fun `parear de verdade troca para o repositorio ao vivo e descobre o workspace`() = runBlocking {
        val g = gerenciador()
        assertNull(g.repositorio.value)
        val r = g.parear("""{"v":1}""")
        assertEquals(ResultadoPareamento.Sucesso, r)
        val repo = g.repositorio.value
        assertNotNull(repo)
        assertEquals("PC do Paulo", repo!!.conexao.value?.mandatario?.nome)
        assertEquals("celular-1", cofre.lerDeviceId())
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
        assertTrue(g.temPareamentoSalvo)
        // O hello saiu sem workspace (o QR não traz) e as chamadas seguintes usam a descoberta.
        assertTrue(nativo.enviados.first().contains("\"bancadas_solicitadas\":[]"))
        assertTrue(nativo.enviados.any { it.contains("\"bancada_id\":\"bancada-1\"") })
    }

    @Test
    fun `PC recusa - erro claro na tela e nada fica salvo`() = runBlocking {
        nativo.erroParear =
            ErroTransporte(CodigoErroTransporte.PAREAMENTO_RECUSADO, "recusado pelo PC")
        val g = gerenciador()
        val r = g.parear("""{"v":1}""")
        assertTrue(r is ResultadoPareamento.Falha)
        assertTrue((r as ResultadoPareamento.Falha).mensagem.contains("recusou"))
        assertEquals(EstadoPareamento.Erro(r.mensagem), g.estado.value)
        assertNull(g.repositorio.value)
        assertFalse(g.temPareamentoSalvo)
    }

    @Test
    fun `PC inacessivel - mensagem de rede e permanece na previa`() = runBlocking {
        nativo.erroParear = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "x")
        val g = gerenciador()
        val r = g.parear("""{"v":1}""") as ResultadoPareamento.Falha
        assertTrue(r.mensagem.contains("alcançar o PC"))
        assertNull(g.repositorio.value)
    }

    @Test
    fun `pareou mas conexao falhou - modo real continua com erro e reconecta depois`() = runBlocking {
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "x")
        val g = gerenciador()
        val r = g.parear("""{"v":1}""")
        assertTrue(r is ResultadoPareamento.Falha)
        assertNotNull(g.repositorio.value)
        assertTrue(g.temPareamentoSalvo)
        nativo.erroConectar = null
        assertEquals(ResultadoPareamento.Sucesso, g.reconectar())
        assertNotNull(g.repositorio.value!!.conexao.value)
    }

    @Test
    fun `estado salvo reabre em modo real e reconecta sozinho`() = runBlocking {
        val primeiro = gerenciador()
        primeiro.parear("""{"v":1}""")
        primeiro.repositorio.value!!.encerrar()
        nativo.conectado.set(false)
        // O mesmo nativo falso atende as duas sessões; deixa o último poll da escuta antiga acabar.
        delay(100)

        val reaberto = gerenciador()
        assertTrue(reaberto.temPareamentoSalvo)
        assertTrue(reaberto.restaurar())
        assertEquals("PC do Paulo", reaberto.repositorio.value!!.conexao.value?.mandatario?.nome)
    }

    @Test
    fun `restaurar sem pareamento nao faz nada`() = runBlocking {
        val g = gerenciador()
        assertFalse(g.restaurar())
        assertNull(g.repositorio.value)
        assertTrue(nativo.chamadasConectar.isEmpty())
    }

    @Test
    fun `restaurar com chave do Keystore perdida descarta o pareamento`() = runBlocking {
        gerenciador().parear("""{"v":1}""")
        cifra.chave = 0x22
        val g = gerenciador()
        assertFalse(g.restaurar())
        assertFalse(g.temPareamentoSalvo)
        assertTrue(armazem.blobs.isEmpty())
    }

    @Test
    fun `restaurar com PC fora do ar mantem o modo real e mostra o erro`() = runBlocking {
        gerenciador().parear("""{"v":1}""")
        nativo.conectado.set(false)
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "x")
        val g = gerenciador()
        assertTrue(g.restaurar())
        assertNotNull(g.repositorio.value)
        assertNull(g.repositorio.value!!.conexao.value)
        assertTrue(g.estado.value is EstadoPareamento.Erro)
    }

    @Test
    fun `desparear apaga tudo e volta ao modo previa`() = runBlocking {
        val g = gerenciador()
        g.parear("""{"v":1}""")
        g.desparear()
        assertNull(g.repositorio.value)
        assertFalse(g.temPareamentoSalvo)
        assertTrue(armazem.blobs.isEmpty())
        assertTrue(cifra.apagada)
        assertTrue(nativo.desparearChamado)
        assertEquals(EstadoPareamento.Ocioso, g.estado.value)
    }

    @Test
    fun `baixar arquivo usa o descritor P0 do PC e grava os bytes`() = runBlocking {
        nativo.arquivoP0 = byteArrayOf(9, 8, 7)
        val g = gerenciador()
        g.parear("""{"v":1}""")
        val repo = g.repositorio.value!!
        repo.baixar("pasta/a.bin")
        assertEquals(1f, repo.transferencia.value!!.progresso)
        assertTrue(nativo.descritoresP0.single().contains("\"transferencia_id\":\"t-1\""))
        assertEquals("pasta/a.bin", salvos.single().first)
    }
}
