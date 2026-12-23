package br.com.atelier.companion

import br.com.atelier.companion.platform.network.ClienteTelaNativo
import br.com.atelier.companion.platform.network.CodigoErroTransporte
import br.com.atelier.companion.platform.network.ControladorTelaRemota
import br.com.atelier.companion.platform.network.ErroTransporte
import br.com.atelier.companion.platform.network.EventoTela
import br.com.atelier.companion.platform.network.FaseTelaRemota
import br.com.atelier.companion.platform.network.GeometriaTelaRemota
import br.com.atelier.companion.platform.network.ModoTelaRemota
import br.com.atelier.companion.platform.network.MonitorRemoto
import br.com.atelier.companion.platform.network.SessaoTelaAberta
import br.com.atelier.companion.platform.network.SuperficieQuadroTela
import br.com.atelier.companion.platform.network.TileWebp
import br.com.atelier.companion.platform.network.ViewportTelaRemota
import br.com.atelier.companion.platform.security.ElevacaoTelaP256
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

private class SuperficieFalsa : SuperficieQuadroTela {
    var quadrosAplicados = 0
    var ultimoTamanho: Pair<Int, Int>? = null
    var limpaChamada = 0
    var falharDecodificacao = false
    val ordemAcoes = mutableListOf<String>()

    override fun aplicarQuadro(
        largura: Int,
        altura: Int,
        completo: Boolean,
        tiles: List<TileWebp>,
    ): Boolean {
        if (falharDecodificacao) return false
        quadrosAplicados++
        ultimoTamanho = largura to altura
        ordemAcoes += "aplicar"
        return true
    }

    override fun limpar() {
        limpaChamada++
        ultimoTamanho = null
    }
}

private class ClienteTelaFalso(
    private val superficie: SuperficieFalsa? = null,
) : ClienteTelaNativo {
    val eventos = LinkedBlockingQueue<EventoTela>()
    val acks = mutableListOf<Long>()
    val entradas = mutableListOf<String>()
    val elevacoes = mutableListOf<QuadElevacao>()
    val monitoresTrocados = mutableListOf<String>()
    var rebaixarChamado = 0
    var fecharChamado = 0
    var modoNaAbertura = "somente_ver"
    var erroNaAbertura: ErroTransporte? = null

    data class QuadElevacao(
        val nonce: String,
        val expiraEm: Long,
        val chavePubB64: String,
        val assinaturaDerB64: String,
    )

    override fun abrirTelaRemota(
        estadoJson: String,
        parDeviceId: String?,
        enderecosOverride: List<String>,
        monitorId: String?,
        larguraMax: Int,
        fpsMax: Int,
    ): SessaoTelaAberta {
        erroNaAbertura?.let { throw it }
        return SessaoTelaAberta(
            sessaoId = "sessao-42",
            hospedeiroDeviceId = parDeviceId ?: "pc-host-1",
            monitorAtivo = "m1",
            monitores =
                listOf(
                    MonitorRemoto("m1", "Monitor 1", 0, 0, 1920, 1080, true),
                    MonitorRemoto("m2", "Monitor 2", 1920, 0, 1280, 720, false),
                ),
            largura = 1920,
            altura = 1080,
            modo = modoNaAbertura,
        )
    }

    override fun receberEventoTela(timeoutMs: Int): EventoTela? =
        eventos.poll(timeoutMs.toLong().coerceAtMost(30L), TimeUnit.MILLISECONDS)

    override fun enviarAckTela(geracao: Long) {
        acks += geracao
        superficie?.ordemAcoes?.add("ack:$geracao")
    }

    override fun trocarMonitorTela(monitorId: String) {
        monitoresTrocados += monitorId
    }

    override fun mensagemElevarControleTela(
        sessaoId: String,
        hospedeiroDeviceId: String,
        companionDeviceId: String,
        nonceCliente: String,
        expiraEm: Long,
    ): ByteArray {
        val out = ByteArrayOutputStream()
        out.write("atelier-tela-controlar-v1\u0000".toByteArray(Charsets.UTF_8))
        for (s in listOf(sessaoId, hospedeiroDeviceId, companionDeviceId, nonceCliente)) {
            val b = s.toByteArray(Charsets.UTF_8)
            out.write(ByteBuffer.allocate(4).putInt(b.size).array())
            out.write(b)
        }
        out.write(ByteBuffer.allocate(8).putLong(expiraEm).array())
        return out.toByteArray()
    }

    override fun elevarControleTela(
        nonceCliente: String,
        expiraEm: Long,
        chavePubSpkiB64: String,
        assinaturaDerB64: String,
    ) {
        elevacoes += QuadElevacao(nonceCliente, expiraEm, chavePubSpkiB64, assinaturaDerB64)
    }

    override fun rebaixarVerTela() {
        rebaixarChamado++
    }

    override fun enviarMouseMoveTela(xNorm: Float, yNorm: Float) {
        entradas += "move:$xNorm,$yNorm"
    }

    override fun enviarMouseBotaoTela(botao: Int, pressionado: Boolean, xNorm: Float, yNorm: Float) {
        entradas += "btn:$botao:$pressionado:$xNorm,$yNorm"
    }

    override fun enviarRodaTela(dx: Int, dy: Int) {
        entradas += "roda:$dx,$dy"
    }

    override fun enviarTeclaTela(codigo: String, pressionado: Boolean, mods: Int) {
        entradas += "tecla:$codigo:$pressionado:$mods"
    }

    override fun enviarColarTextoTela(texto: String) {
        entradas += "colar:$texto"
    }

    override fun fecharTelaRemota() {
        fecharChamado++
    }
}

class TelaRemotaTest {
    @Test
    fun coordenadasNormalizadasComLetterboxVerticalSemZoom() {
        // Celular em retrato 400×800 exibindo tela 16:9 (1600×900) -> fit = 400×225, top = 287.5
        val fit = GeometriaTelaRemota.retanguloFit(400f, 800f, 1600, 900)!!
        assertEquals(0f, fit.left, 0.01f)
        assertEquals(287.5f, fit.top, 0.01f)
        assertEquals(400f, fit.width, 0.01f)
        assertEquals(225f, fit.height, 0.01f)

        val vp = ViewportTelaRemota()
        // Faixa preta superior e inferior -> null (nunca clica fora da tela)
        assertNull(GeometriaTelaRemota.converterToqueParaNormalizado(200f, 100f, 400f, 800f, 1600, 900, vp))
        assertNull(GeometriaTelaRemota.converterToqueParaNormalizado(200f, 700f, 400f, 800f, 1600, 900, vp))

        // Centro exato da tela
        val centro = GeometriaTelaRemota.converterToqueParaNormalizado(200f, 400f, 400f, 800f, 1600, 900, vp)!!
        assertEquals(0.5f, centro.x, 0.001f)
        assertEquals(0.5f, centro.y, 0.001f)

        // Canto superior esquerdo da imagem
        val canto = GeometriaTelaRemota.converterToqueParaNormalizado(0f, 287.5f, 400f, 800f, 1600, 900, vp)!!
        assertEquals(0f, canto.x, 0.001f)
        assertEquals(0f, canto.y, 0.001f)
    }

    @Test
    fun coordenadasNormalizadasComZoomPanELetterboxHorizontal() {
        // Tela paisagem 1000×500 exibindo monitor quadrado 500×500 -> fit = 500×500, left = 250
        // Zoom 2×: imagem ocupa 1000×1000 (maxPanX = 0, maxPanY = 250). PanY = +100 desloca a imagem 100px p/ baixo.
        val vp =
            GeometriaTelaRemota.aplicarTransformacao(
                atual = ViewportTelaRemota(),
                fatorZoom = 2f,
                deltaPanX = 999f, // deve ser limitado a 0 (500*2 == 1000)
                deltaPanY = 100f,
                containerLargura = 1000f,
                containerAltura = 500f,
                imagemLargura = 500,
                imagemAltura = 500,
            )
        assertEquals(2f, vp.zoom, 0.001f)
        assertEquals(0f, vp.panX, 0.001f)
        assertEquals(100f, vp.panY, 0.001f)
        assertTrue(vp.ampliado)

        // Um toque em (500, 350): com panY=+100, equivale ao centro da imagem (baseY = (350-100-250)/2 + 250 = 250 -> yNorm = 0.5).
        val c1 = GeometriaTelaRemota.converterToqueParaNormalizado(500f, 350f, 1000f, 500f, 500, 500, vp)!!
        assertEquals(0.5f, c1.x, 0.001f)
        assertEquals(0.5f, c1.y, 0.001f)

        // Um toque em (750, 100): baseX = (750-500)/2 + 500 = 625 -> (625-250)/500 = 0.75;
        // baseY = (100-100-250)/2 + 250 = 125 -> 125/500 = 0.25.
        val c2 = GeometriaTelaRemota.converterToqueParaNormalizado(750f, 100f, 1000f, 500f, 500, 500, vp)!!
        assertEquals(0.75f, c2.x, 0.001f)
        assertEquals(0.25f, c2.y, 0.001f)

        // Zoom é limitado a 5× no máximo e 1× no mínimo (resetando pan em 1×).
        val max =
            GeometriaTelaRemota.aplicarTransformacao(vp, 10f, 0f, 0f, 1000f, 500f, 500, 500)
        assertEquals(5f, max.zoom, 0.001f)
        val min =
            GeometriaTelaRemota.aplicarTransformacao(max, 0.1f, 50f, 50f, 1000f, 500f, 500, 500)
        assertEquals(ViewportTelaRemota(1f, 0f, 0f), min)
    }

    @Test
    fun inicioForcadoEmSomenteVerRejeitaEntradaEIgnoraControlarNaoSolicitado() = runBlocking {
        val sup = SuperficieFalsa()
        val cli = ClienteTelaFalso(sup).apply { modoNaAbertura = "controlar" }
        val ctrl = ControladorTelaRemota(cli, sup, io = Dispatchers.IO, esperaEventoMs = 10)
        try {
            assertTrue(ctrl.abrir(this, """{"v":1}""", "comp-1", "pc-1"))
            assertEquals(FaseTelaRemota.ATIVA, ctrl.estado.value.fase)
            assertEquals(ModoTelaRemota.SOMENTE_VER, ctrl.estado.value.modo)

            // Servidor envia Estado("controlar") espontâneo sem pedido local -> DEVE ser ignorado!
            ctrl.processarEvento(EventoTela.Estado(modo = "controlar", motivo = null, monitorAtivo = "m1"))
            assertEquals(ModoTelaRemota.SOMENTE_VER, ctrl.estado.value.modo)

            // Nenhuma entrada sai em Somente ver.
            assertFalse(ctrl.enviarCliqueEsquerdo(0.5f, 0.5f))
            assertFalse(ctrl.enviarCliqueDireito(0.2f, 0.3f))
            assertFalse(ctrl.enviarTeclaEspecial("Enter"))
            assertFalse(ctrl.enviarColarTexto("segredo"))
            assertTrue(cli.entradas.isEmpty())

            // Backpressure real: quadro só envia ACK depois de decodificar/aplicar na superfície.
            assertTrue(
                ctrl.processarEvento(
                    EventoTela.Quadro(
                        geracao = 1L,
                        largura = 1920,
                        altura = 1080,
                        completo = true,
                        tiles = emptyList(),
                    )
                )
            )
            assertEquals(listOf("aplicar", "ack:1"), sup.ordemAcoes)
            assertEquals(1L, ctrl.estado.value.geracaoQuadro)

            // Dimensões acima de 8192 são recusadas sem enviar ACK.
            assertFalse(
                ctrl.processarEvento(
                    EventoTela.Quadro(
                        geracao = 2L,
                        largura = 9000,
                        altura = 100,
                        completo = true,
                        tiles = emptyList(),
                    )
                )
            )
            assertEquals(listOf(1L), cli.acks)
            assertEquals(FaseTelaRemota.ERRO, ctrl.estado.value.fase)
        } finally {
            ctrl.fechar()
        }
    }

    @Test
    fun elevacaoP256ComNonceEExpiraEmHabilitaControleEDecayVoltaParaSomenteVer() = runBlocking {
        val sup = SuperficieFalsa()
        val cli = ClienteTelaFalso(sup)
        val agoraFixo = 1_800_000_000L
        val ctrl =
            ControladorTelaRemota(
                cliente = cli,
                superficie = sup,
                io = Dispatchers.IO,
                esperaEventoMs = 10,
                relogioUnix = { agoraFixo },
                geradorNonce = { "00112233445566778899aabbccddeeff" },
            )
        try {
            assertTrue(ctrl.abrir(this, """{"v":1}""", "comp-99", "pc-host-9"))

            // Prepara pedido canônico com nonce + expira_em = agora + 120.
            val pedido = ctrl.prepararPedidoElevacao()!!
            assertEquals("00112233445566778899aabbccddeeff", pedido.nonceCliente)
            assertEquals(agoraFixo + 120L, pedido.expiraEm)
            assertTrue(
                String(pedido.mensagem.copyOfRange(0, 26), Charsets.UTF_8) ==
                    "atelier-tela-controlar-v1\u0000"
            )

            // Assina de verdade com ECDSA P-256 (SHA256withECDSA) na JVM e valida a assinatura.
            val kpg =
                KeyPairGenerator.getInstance("EC").apply {
                    initialize(ECGenParameterSpec("secp256r1"))
                }
            val par = kpg.generateKeyPair()
            val sig = Signature.getInstance("SHA256withECDSA")
            sig.initSign(par.private)
            sig.update(pedido.mensagem)
            val der = sig.sign()

            val pacote = ElevacaoTelaP256.empacotarAssinatura(pedido, par.public.encoded, der)
            assertTrue(ctrl.enviarElevacaoAssinada(pacote))
            assertEquals(1, cli.elevacoes.size)
            val env = cli.elevacoes.single()
            assertEquals(pedido.nonceCliente, env.nonce)
            assertEquals(agoraFixo + 120L, env.expiraEm)
            val verif = Signature.getInstance("SHA256withECDSA")
            verif.initVerify(par.public)
            verif.update(pedido.mensagem)
            assertTrue(verif.verify(Base64.getDecoder().decode(env.assinaturaDerB64)))

            // Servidor aprova -> entra em CONTROLAR!
            assertTrue(ctrl.processarEvento(EventoTela.Estado("controlar", null, "m1")))
            assertEquals(ModoTelaRemota.CONTROLAR, ctrl.estado.value.modo)

            // Agora clique esquerdo, clique direito, tecla e colar funcionam!
            assertTrue(ctrl.enviarCliqueEsquerdo(0.25f, 0.75f))
            assertTrue(ctrl.enviarCliqueDireito(0.5f, 0.5f))
            assertTrue(ctrl.enviarTeclaEspecial("Enter"))
            assertTrue(ctrl.enviarColarTexto("olá tori"))
            assertTrue(cli.entradas.contains("move:0.25,0.75"))
            assertTrue(cli.entradas.contains("btn:0:true:0.25,0.75"))
            assertTrue(cli.entradas.contains("btn:0:false:0.25,0.75"))
            assertTrue(cli.entradas.contains("btn:2:true:0.5,0.5"))
            assertTrue(cli.entradas.contains("tecla:Enter:true:0"))
            assertTrue(cli.entradas.contains("colar:olá tori"))

            // Decay automático de 2 min ("inatividade") volta para Somente ver com aviso claro e bloqueia entrada.
            assertTrue(ctrl.processarEvento(EventoTela.Estado("somente_ver", "inatividade", "m1")))
            assertEquals(ModoTelaRemota.SOMENTE_VER, ctrl.estado.value.modo)
            assertNotNull(ctrl.estado.value.aviso)
            assertTrue(ctrl.estado.value.aviso!!.contains("2 min"))
            val antes = cli.entradas.size
            assertFalse(ctrl.enviarCliqueEsquerdo(0.1f, 0.1f))
            assertEquals(antes, cli.entradas.size)

            // Encerramento limpa o estado, chama fecharTelaRemota e limpa a superfície (Bitmap).
            val limpasAntes = sup.limpaChamada
            ctrl.fechar()
            assertEquals(FaseTelaRemota.ENCERRADA, ctrl.estado.value.fase)
            assertEquals(ModoTelaRemota.SOMENTE_VER, ctrl.estado.value.modo)
            assertTrue(cli.fecharChamado >= 1)
            assertTrue(sup.limpaChamada > limpasAntes)
        } finally {
            ctrl.fechar()
        }
    }

    @Test
    fun errosDoHospedeiroTemMensagensClarasEmPortugues() = runBlocking {
        val sup = SuperficieFalsa()
        val cli = ClienteTelaFalso(sup)
        cli.erroNaAbertura =
            ErroTransporte(
                CodigoErroTransporte.TELA_RECUSADA,
                "tela_desabilitada: o Portal de Tela está desligado",
            )
        val ctrl = ControladorTelaRemota(cli, sup, io = Dispatchers.IO)
        assertFalse(ctrl.abrir(this, """{"v":1}""", "comp-1", "pc-1"))
        assertEquals(FaseTelaRemota.ERRO, ctrl.estado.value.fase)
        assertTrue(ctrl.estado.value.erroFatal!!.contains("desligado"))

        val codigos =
            listOf(
                "tela_desabilitada",
                "companion_nao_autorizado",
                "companion_nao_permitido",
                "chave_p256_nao_fixada",
                "backend_tela_indisponivel",
                "limite_sessoes_tela",
            )
        for (codigo in codigos) {
            val msg = ControladorTelaRemota.mensagemCodigoHospedeiro(codigo)
            assertTrue("mensagem vazia para $codigo", msg.isNotBlank())
            assertFalse("mensagem genérica para $codigo: $msg", msg.contains("($codigo)"))
        }
    }
}
