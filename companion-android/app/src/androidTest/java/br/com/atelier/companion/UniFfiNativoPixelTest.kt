package br.com.atelier.companion

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import br.com.atelier.companion.ffi.ErroCompanionFfi
import br.com.atelier.companion.ffi.SessaoTransporteFfi
import br.com.atelier.companion.ffi.decodificarQrV1
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.PonteTransporteUniFfi
import br.com.atelier.companion.platform.network.TransporteNativoUniFfi
import br.com.atelier.companion.platform.security.ArmazemArquivos
import br.com.atelier.companion.platform.security.CofreEstadoTransporte
import br.com.atelier.companion.platform.security.CofreTransporteKeystore
import java.io.File
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Carrega de verdade `libatelier_companion_ffi.so` (via JNA/UniFFI) no aparelho e passa pelo
 * Keystore real. Nenhum PC é necessário: o pareamento aponta para um endereço fechado e o que se
 * confere é o erro controlado, vindo do Rust, em vez de travar ou derrubar o app.
 */
@RunWith(AndroidJUnit4::class)
class UniFfiNativoPixelTest {
    private val contexto = InstrumentationRegistry.getInstrumentation().targetContext
    private val pasta = File(contexto.cacheDir, "uniffi-teste")
    private val cofreKeystore = CofreTransporteKeystore("atelier_teste_uniffi")

    @Before
    fun limpar() {
        pasta.deleteRecursively()
    }

    @After
    fun apagar() {
        pasta.deleteRecursively()
        cofreKeystore.apagar()
    }

    private val qrFechado =
        """{"v":1,"fp_sha256":"${"ab".repeat(32)}","token":"${"cd".repeat(32)}","enderecos":["10.0.2.2:9"]}"""

    @Test
    fun decodificaQrValidoComARustReal() {
        val qr = decodificarQrV1(qrFechado)
        assertEquals(1, qr.v.toInt())
        assertEquals("ab".repeat(32), qr.fpSha256)
        assertEquals("cd".repeat(32), qr.token)
        assertEquals(listOf("10.0.2.2:9"), qr.enderecos)
    }

    @Test
    fun qrInvalidoViraErroControlado() {
        for (ruim in listOf("isto nao e json", "{}", """{"v":2,"fp_sha256":"x","token":"y","enderecos":[]}""")) {
            try {
                decodificarQrV1(ruim)
                fail("QR inválido aceito: $ruim")
            } catch (_: ErroCompanionFfi.QrInvalido) {}
        }
    }

    @Test
    fun geraIdentidadeJsonOpaca() {
        val sessao = SessaoTransporteFfi.nova()
        val a = sessao.gerarIdentidadeJson("Pixel 7")
        val b = sessao.gerarIdentidadeJson("Pixel 7")
        JSONObject(a) // é JSON
        assertTrue(a.length > 50)
        assertNotEquals("cada identidade é nova", a, b)
        assertFalse(sessao.estaConectado())
    }

    @Test
    fun sessaoSemConexaoRespondeDesconectado() {
        val sessao = SessaoTransporteFfi.nova()
        try {
            sessao.enviarQuadroUrgente("""{"tipo":"x"}""")
            fail("enviar sem conexão deveria falhar")
        } catch (_: ErroCompanionFfi.Desconectado) {}
        try {
            sessao.receberQuadroUrgente(10u)
            fail("receber sem conexão deveria falhar")
        } catch (_: ErroCompanionFfi.Desconectado) {}
        try {
            sessao.conectar("{}", emptyList())
            fail("estado vazio deveria ser inválido")
        } catch (_: ErroCompanionFfi.EstadoInvalido) {}
    }

    @Test
    fun parearEmEnderecoFechadoDaErroControladoSemTravar() {
        val sessao = SessaoTransporteFfi.nova()
        val identidade = sessao.gerarIdentidadeJson("Pixel 7")
        val inicio = System.nanoTime()
        try {
            sessao.parearComQr(identidade, qrFechado, "Pixel 7")
            fail("não há PC em 10.0.2.2:9")
        } catch (_: ErroCompanionFfi.ConexaoIndisponivel) {
        } catch (_: ErroCompanionFfi.PrazoEsgotado) {}
        val segundos = (System.nanoTime() - inicio) / 1e9
        assertTrue("demorou ${segundos}s para falhar", segundos < 60)
        assertFalse(sessao.estaConectado())
    }

    @Test
    fun pontePassaPeloKeystoreRealEFalhaSemGravarEstado() = runBlocking {
        val cofre = CofreEstadoTransporte(cofreKeystore, ArmazemArquivos(pasta))
        val ponte = PonteTransporteUniFfi(TransporteNativoUniFfi(), cofre, "Pixel 7")

        val identidade = ponte.gerarOuCarregarIdentidade()
        assertEquals("a identidade persiste cifrada entre chamadas", identidade, ponte.gerarOuCarregarIdentidade())
        val noDisco = File(pasta, CofreEstadoTransporte.IDENTIDADE).readBytes()
        assertFalse(
            "o JSON da identidade não pode estar em claro no disco",
            String(noDisco, Charsets.ISO_8859_1).contains("ed25519"),
        )

        try {
            ponte.parearComQr(qrFechado)
            fail("não há PC em 10.0.2.2:9")
        } catch (e: ErroTransporte) {
            assertTrue(
                e.codigo == CodigoErroTransporte.CONEXAO_INDISPONIVEL ||
                    e.codigo == CodigoErroTransporte.PRAZO_ESGOTADO
            )
        }
        assertFalse(ponte.temEstadoPareado)
        assertFalse(ponte.conectado.value)
        assertFalse("sem estado salvo não há o que reconectar", ponte.reconectar(br.com.atelier.companion.platform.network.RotaRede.LAN))

        ponte.desparear()
        assertFalse(File(pasta, CofreEstadoTransporte.IDENTIDADE).exists())
    }
}
