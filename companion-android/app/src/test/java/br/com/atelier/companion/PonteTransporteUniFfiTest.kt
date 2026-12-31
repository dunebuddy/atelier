package br.com.atelier.companion

import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.PonteTransporteUniFfi
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.platform.network.TransporteNativoUniFfi
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.launch
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class PonteTransporteUniFfiTest {
    private val nativo = NativoFalso()
    private val cifra = CifraFalsa()
    private val armazem = ArmazemMemoria()
    private val cofre = CofreEstadoTransporte(cifra, armazem)
    private val salvos = mutableListOf<Pair<String, ByteArray>>()

    private fun ponte() =
        PonteTransporteUniFfi(
            nativo,
            cofre,
            "Pixel 7",
            io = Dispatchers.IO,
            esperaEscutaMs = 20,
            pausaAposErroMs = 5,
            salvarArquivo = { caminho, dados -> salvos += caminho to dados },
        )

    @Test
    fun `identidade e gerada uma vez e guardada cifrada`() = runBlocking {
        val p = ponte()
        val primeira = p.gerarOuCarregarIdentidade()
        val segunda = p.gerarOuCarregarIdentidade()
        assertEquals(primeira, segunda)
        assertEquals(1, nativo.identidadesGeradas)
        val blob = armazem.blobs.getValue("identidade.bin")
        assertFalse(String(blob, Charsets.ISO_8859_1).contains("segredo"))
    }

    @Test
    fun `parear guarda o estado cifrado e abre a conexao real`() = runBlocking {
        val p = ponte()
        val estado = p.parearComQr("""{"v":1}""")
        assertEquals("celular-1", estado.deviceId)
        assertEquals(estado.estadoJson, cofre.lerEstado())
        assertFalse(String(armazem.blobs.getValue("estado_pareado.bin")).contains("pareado"))
        assertEquals(listOf(estado.estadoJson), nativo.chamadasConectar)
        assertTrue(p.conectado.value)
        assertEquals("PC do Paulo", p.conexao.value?.mandatarioNome)
        assertTrue(p.temEstadoPareado)
    }

    @Test
    fun `informa identidade antes da primeira discagem e guarda estado recuperado`() = runBlocking {
        val p = ponte()
        val identidade = p.gerarOuCarregarIdentidade()
        val recuperado = """{"estado":"credenciais recuperadas"}"""
        nativo.aoConectar = {
            assertEquals(listOf(identidade), nativo.identidadesInformadas)
            nativo.estadoAtualizado.set(recuperado)
        }
        p.parearComQr("""{"v":1}""")
        assertEquals(recuperado, cofre.lerEstado())
        p.desconectar()
        assertTrue(p.reconectar(RotaRede.LAN))
        assertEquals(recuperado, nativo.chamadasConectar.last())
        assertEquals(listOf(identidade), nativo.identidadesInformadas)
    }

    @Test
    fun `escuta guarda estado atualizado mesmo sem quadro para entregar`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        val renovado = """{"estado":"credenciais renovadas"}"""
        nativo.estadoAtualizado.set(renovado)
        val escuta = launch { p.quadrosRecebidos().collect { fail("nenhum quadro deveria chegar") } }
        try {
            withTimeout(2_000) { while (cofre.lerEstado() != renovado) kotlinx.coroutines.delay(5) }
            assertTrue(nativo.chamadasReceber.get() > 0)
        } finally {
            escuta.cancel()
        }
    }

    @Test
    fun `pareamento recusado lanca erro claro e nao grava estado`() = runBlocking {
        nativo.erroParear =
            ErroTransporte(CodigoErroTransporte.PAREAMENTO_RECUSADO, "O PC recusou o pareamento.")
        val p = ponte()
        try {
            p.parearComQr("""{"v":1}""")
            fail("deveria falhar")
        } catch (e: ErroTransporte) {
            assertEquals(CodigoErroTransporte.PAREAMENTO_RECUSADO, e.codigo)
        }
        assertFalse(p.temEstadoPareado)
        assertFalse(p.conectado.value)
        assertTrue(nativo.chamadasConectar.isEmpty())
    }

    @Test
    fun `pareou mas a conexao falhou - estado fica salvo e o erro fica registrado`() = runBlocking {
        nativo.erroConectar = ErroTransporte(CodigoErroTransporte.CONEXAO_INDISPONIVEL, "sem rota")
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        assertTrue(p.temEstadoPareado)
        assertFalse(p.conectado.value)
        assertEquals(CodigoErroTransporte.CONEXAO_INDISPONIVEL, p.ultimoErro.value?.codigo)
        nativo.erroConectar = null
        assertTrue(p.reconectar(RotaRede.LAN))
        assertTrue(p.conectado.value)
        assertNull(p.ultimoErro.value)
    }

    @Test
    fun `reconectar sem estado salvo devolve falso e nem toca no nativo`() = runBlocking {
        assertFalse(ponte().reconectar(RotaRede.LAN))
        assertTrue(nativo.chamadasConectar.isEmpty())
    }

    @Test
    fun `reconectar sem rota nao tenta conectar`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        p.desconectar()
        nativo.chamadasConectar.clear()
        assertFalse(p.reconectar(RotaRede.NENHUMA))
        assertTrue(nativo.chamadasConectar.isEmpty())
    }

    @Test
    fun `reconectar reabre com o estado decifrado e reaproveita conexao de pe`() = runBlocking {
        val p = ponte()
        val estado = p.parearComQr("""{"v":1}""")
        p.desconectar()
        nativo.chamadasConectar.clear()
        assertTrue(p.reconectar(RotaRede.TAILSCALE))
        assertEquals(listOf(estado.estadoJson), nativo.chamadasConectar)
        assertTrue(p.reconectar(RotaRede.LAN)) // já conectado: não rediscar
        assertEquals(1, nativo.chamadasConectar.size)
    }

    @Test
    fun `estado ilegivel por chave perdida e descartado`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        p.desconectar()
        cifra.chave = 0x22
        assertFalse(p.reconectar(RotaRede.LAN))
        assertFalse(p.temEstadoPareado)
    }

    @Test
    fun `escuta entrega os quadros do canal urgente`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        nativo.recebidos += """{"tipo":"a"}"""
        nativo.recebidos += """{"tipo":"b"}"""
        val lidos = mutableListOf<String>()
        val job = launch(Dispatchers.Default) { p.quadrosRecebidos().collect { lidos += it } }
        withTimeout(2_000) { while (lidos.size < 2) kotlinx.coroutines.delay(5) }
        job.cancel()
        assertEquals(listOf("""{"tipo":"a"}""", """{"tipo":"b"}"""), lidos)
    }

    @Test
    fun `escuta espera a conexao em vez de ficar chamando o nativo`() = runBlocking {
        val p = ponte()
        val lidos = mutableListOf<String>()
        val job = launch(Dispatchers.Default) { p.quadrosRecebidos().collect { lidos += it } }
        kotlinx.coroutines.delay(150)
        assertEquals(0, nativo.chamadasReceber.get())
        p.parearComQr("""{"v":1}""")
        nativo.recebidos += """{"tipo":"x"}"""
        withTimeout(2_000) { while (lidos.isEmpty()) kotlinx.coroutines.delay(5) }
        job.cancel()
        assertEquals(1, lidos.size)
    }

    @Test
    fun `queda do canal marca desconectado e a escuta para de consultar`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        val job = launch(Dispatchers.Default) { p.quadrosRecebidos().collect {} }
        nativo.conectado.set(false) // o Rust passa a responder Desconectado
        withTimeout(2_000) { p.conectado.first { !it } }
        val chamadas = nativo.chamadasReceber.get()
        kotlinx.coroutines.delay(100)
        assertEquals(chamadas, nativo.chamadasReceber.get())
        job.cancel()
    }

    @Test
    fun `envio com falha nao lanca e registra o erro`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        nativo.erroEnviar = ErroTransporte(CodigoErroTransporte.DESCONECTADO, "caiu")
        nativo.conectado.set(false)
        assertFalse(p.enviarQuadro("""{"tipo":"hello"}"""))
        assertEquals(CodigoErroTransporte.DESCONECTADO, p.ultimoErro.value?.codigo)
        assertFalse(p.conectado.value)
    }

    @Test
    fun `download P0 entrega os bytes e reporta progresso`() = runBlocking {
        nativo.arquivoP0 = byteArrayOf(1, 2, 3)
        val p = ponte()
        val progresso = mutableListOf<Float>()
        val ok = p.baixarTransferenciaP0("dir/a.bin", """{"transferencia_id":"t"}""", { progresso += it })
        assertTrue(ok)
        assertEquals(listOf(0f, 1f), progresso)
        assertEquals("dir/a.bin", salvos.single().first)
        assertArrayEquals(byteArrayOf(1, 2, 3), salvos.single().second)
    }

    @Test
    fun `download P0 cancelado nao grava arquivo`() = runBlocking {
        val p = ponte()
        val ok =
            p.baixarTransferenciaP0("a.bin", "{}") { if (it == 0f) runBlocking { p.cancelarCargaP0() } }
        assertFalse(ok)
        assertTrue(salvos.isEmpty())
    }

    @Test
    fun `desparear desconecta e apaga identidade, estado e chave`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        p.desparear()
        assertFalse(p.conectado.value)
        assertNull(p.conexao.value)
        assertTrue(nativo.desparearChamado)
        assertTrue(armazem.blobs.isEmpty())
        assertTrue(cifra.apagada)
        assertFalse(p.temEstadoPareado)
    }

    @Test
    fun `decodificar QR delega ao nativo`() {
        assertEquals(1, ponte().decodificarQrNativo("""{"v":1}""").versao)
        assertNotNull(runCatching { ponte().decodificarQrNativo("lixo") }.exceptionOrNull())
    }

    @Test
    fun `valores negativos do upload sao recusados antes da conversao`() {
        with(TransporteNativoUniFfi) {
            assertEquals(0UL, 0L.paraU64())
            val erro = runCatching { (-1L).paraU64() }.exceptionOrNull() as ErroTransporte
            assertEquals(CodigoErroTransporte.UPLOAD_INVALIDO, erro.codigo)
        }
    }

    @Test
    fun `upload de anexo roda no nativo e devolve os tipos do transporte`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        val iniciado = p.iniciarUploadAnexo("ws", "conv", 1, "foto.png", "image/png", 700_000, "0".repeat(64))
        assertEquals(2L, iniciado.totalChunks)
        val ack = p.enviarChunkUploadAnexo(iniciado.uploadId, 0, ByteArray(3))
        assertEquals(1L, ack.proximoIndice)
        assertEquals("imagem", p.finalizarUploadAnexo(iniciado.uploadId, 1).anexoTipo)
        p.cancelarUploadAnexo(iniciado.uploadId)
        assertEquals(
            listOf("iniciar:foto.png", "chunk:0:3", "finalizar:${iniciado.uploadId}", "cancelar:${iniciado.uploadId}"),
            nativo.operacoesUpload.toList(),
        )
    }

    @Test
    fun `recusa do PC no upload volta ao chamador sem derrubar a conexao`() = runBlocking {
        val p = ponte()
        p.parearComQr("""{"v":1}""")
        nativo.erroUpload =
            ErroTransporte(
                CodigoErroTransporte.UPLOAD_RECUSADO,
                "o arquivo não confere",
                codigoServidor = "sha_divergente",
            )
        try {
            p.finalizarUploadAnexo("a".repeat(32), 1)
            fail("devia lançar")
        } catch (e: ErroTransporte) {
            assertEquals(CodigoErroTransporte.UPLOAD_RECUSADO, e.codigo)
            assertEquals("sha_divergente", e.codigoServidor)
        }
        assertTrue(p.conectado.value)
    }

    @Test
    fun `texto de UploadRecusado separa o codigo estavel da mensagem legivel`() {
        assertEquals(
            "sha_divergente" to "o arquivo não confere: 2 != 3",
            TransporteNativoUniFfi.separarRecusaUpload("sha_divergente: o arquivo não confere: 2 != 3"),
        )
        assertEquals(null to "sem codigo aqui", TransporteNativoUniFfi.separarRecusaUpload("sem codigo aqui"))
        assertEquals(null to "A Rede Pessoal recusou o upload.", TransporteNativoUniFfi.separarRecusaUpload(null))
    }
}
