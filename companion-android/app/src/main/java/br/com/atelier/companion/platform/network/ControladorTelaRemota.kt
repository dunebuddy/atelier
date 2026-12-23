package br.com.atelier.companion.platform.network

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import br.com.atelier.companion.platform.security.AssinaturaElevacaoTela
import br.com.atelier.companion.platform.security.ElevacaoTelaP256
import br.com.atelier.companion.platform.security.PedidoElevacaoTela
import java.util.concurrent.locks.ReentrantReadWriteLock
import kotlin.concurrent.read
import kotlin.concurrent.write
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.yield

/** Superfície mutável onde os tiles WebP são decodificados e aplicados (abstraída para testes JVM). */
interface SuperficieQuadroTela {
    /** Aplica os [tiles] sobre a superfície `largura × altura`; retorna `true` se o quadro é válido. */
    fun aplicarQuadro(largura: Int, altura: Int, completo: Boolean, tiles: List<TileWebp>): Boolean

    /** Limpa e libera toda memória da imagem ao encerrar a sessão. */
    fun limpar()
}

/**
 * Superfície Android real sobre um [Bitmap] mutável ARGB_8888, decodificando cada tile WebP
 * nativamente via Skia (`BitmapFactory.decodeByteArray`, zero dependência externa).
 */
class SuperficieBitmapAndroid : SuperficieQuadroTela {
    private val trava = ReentrantReadWriteLock()
    private val pincel = Paint(Paint.FILTER_BITMAP_FLAG)
    private var bitmap: Bitmap? = null
    private var canvas: Canvas? = null

    /** Copia/exibe o bitmap atual sob trava de leitura segura para o Compose desenhar. */
    fun <R> comBitmap(bloco: (Bitmap?) -> R): R = trava.read { bloco(bitmap) }

    override fun aplicarQuadro(
        largura: Int,
        altura: Int,
        completo: Boolean,
        tiles: List<TileWebp>,
    ): Boolean {
        if (!ControladorTelaRemota.dimensoesValidas(largura, altura)) return false
        val decodificados = ArrayList<Pair<TileWebp, Bitmap>>(tiles.size)
        try {
            for (tile in tiles) {
                if (
                    tile.w <= 0 ||
                        tile.h <= 0 ||
                        tile.x < 0 ||
                        tile.y < 0 ||
                        tile.x + tile.w > largura ||
                        tile.y + tile.h > altura
                ) {
                    return false
                }
                val bmp = BitmapFactory.decodeByteArray(tile.dados, 0, tile.dados.size) ?: return false
                if (bmp.width > tile.w || bmp.height > tile.h) {
                    bmp.recycle()
                    return false
                }
                decodificados.add(tile to bmp)
            }
            trava.write {
                var alvo = bitmap
                if (alvo == null || alvo.isRecycled || alvo.width != largura || alvo.height != altura) {
                    alvo?.recycle()
                    alvo = Bitmap.createBitmap(largura, altura, Bitmap.Config.ARGB_8888)
                    bitmap = alvo
                    canvas = Canvas(alvo)
                }
                val c = canvas ?: Canvas(alvo).also { canvas = it }
                if (completo && decodificados.isEmpty()) {
                    alvo.eraseColor(0xFF000000.toInt())
                }
                for ((tile, bmp) in decodificados) {
                    val dst = Rect(tile.x, tile.y, tile.x + tile.w, tile.y + tile.h)
                    c.drawBitmap(bmp, null, dst, pincel)
                }
            }
            return true
        } finally {
            for ((_, bmp) in decodificados) {
                if (!bmp.isRecycled) bmp.recycle()
            }
        }
    }

    override fun limpar() {
        trava.write {
            canvas = null
            bitmap?.let { if (!it.isRecycled) it.recycle() }
            bitmap = null
        }
    }
}

enum class FaseTelaRemota {
    OCIOSA,
    CONECTANDO,
    ATIVA,
    ENCERRADA,
    ERRO,
}

data class EstadoTelaRemota(
    val fase: FaseTelaRemota = FaseTelaRemota.OCIOSA,
    val sessaoId: String = "",
    val hospedeiroDeviceId: String = "",
    val companionDeviceId: String = "",
    val monitores: List<MonitorRemoto> = emptyList(),
    val monitorAtivo: String = "",
    val largura: Int = 0,
    val altura: Int = 0,
    val modo: ModoTelaRemota = ModoTelaRemota.SOMENTE_VER,
    val geracaoQuadro: Long = 0L,
    val aviso: String? = null,
    val erroFatal: String? = null,
)

/**
 * Orquestra uma sessão do Portal Remoto de Tela (`CANAL_TELA = 0x03`):
 * - nasce sempre em [ModoTelaRemota.SOMENTE_VER] e ignora `"controlar"` não solicitado localmente;
 * - aplica tiles WebP na [superficie] (validando `<= 8192` e `<= 8192×4320`) e envia `ACK` só depois;
 * - bloqueia qualquer envio de entrada fora de [ModoTelaRemota.CONTROLAR];
 * - prepara e envia a elevação assinada ECDSA P-256 (`nonce_cliente` + `expira_em`);
 * - recicla/limpa o `Bitmap` e zera todo estado ao encerrar.
 */
class ControladorTelaRemota(
    private val cliente: ClienteTelaNativo,
    val superficie: SuperficieQuadroTela = SuperficieBitmapAndroid(),
    private val io: CoroutineDispatcher = Dispatchers.IO,
    private val esperaEventoMs: Int = 300,
    private val relogioUnix: () -> Long = { System.currentTimeMillis() / 1000L },
    private val geradorNonce: () -> String = ElevacaoTelaP256::gerarNonceAleatorio,
) {
    private val _estado = MutableStateFlow(EstadoTelaRemota())
    val estado: StateFlow<EstadoTelaRemota> = _estado

    @Volatile private var elevacaoSolicitada = false
    @Volatile private var loopJob: Job? = null

    /** Abre a sessão remota e inicia o loop de recepção de quadros/estados em [escopo]. */
    suspend fun abrir(
        escopo: CoroutineScope,
        estadoJson: String,
        companionDeviceId: String,
        parDeviceId: String?,
        enderecosOverride: List<String> = emptyList(),
        monitorId: String? = null,
        larguraMax: Int = 1280,
        fpsMax: Int = 15,
    ): Boolean {
        fechar()
        elevacaoSolicitada = false
        _estado.value =
            EstadoTelaRemota(
                fase = FaseTelaRemota.CONECTANDO,
                companionDeviceId = companionDeviceId,
                modo = ModoTelaRemota.SOMENTE_VER,
            )
        return try {
            val aberta =
                withContext(io) {
                    cliente.abrirTelaRemota(
                        estadoJson = estadoJson,
                        parDeviceId = parDeviceId,
                        enderecosOverride = enderecosOverride,
                        monitorId = monitorId,
                        larguraMax = larguraMax,
                        fpsMax = fpsMax,
                    )
                }
            if (!dimensoesValidas(aberta.largura, aberta.altura)) {
                withContext(io) { cliente.fecharTelaRemota() }
                _estado.value =
                    EstadoTelaRemota(
                        fase = FaseTelaRemota.ERRO,
                        erroFatal = "O PC enviou dimensões de tela inválidas (${aberta.largura}×${aberta.altura}).",
                    )
                return false
            }
            // Mesmo que um hospedeiro divergente informe outro modo na abertura, nascemos SEMPRE em Somente ver.
            _estado.value =
                EstadoTelaRemota(
                    fase = FaseTelaRemota.ATIVA,
                    sessaoId = aberta.sessaoId,
                    hospedeiroDeviceId = aberta.hospedeiroDeviceId,
                    companionDeviceId = companionDeviceId,
                    monitores = aberta.monitores,
                    monitorAtivo = aberta.monitorAtivo,
                    largura = aberta.largura,
                    altura = aberta.altura,
                    modo = ModoTelaRemota.SOMENTE_VER,
                )
            loopJob = escopo.launch(io) { executarLoopRecepcao() }
            true
        } catch (e: CancellationException) {
            throw e
        } catch (e: ErroTransporte) {
            _estado.value =
                EstadoTelaRemota(
                    fase = FaseTelaRemota.ERRO,
                    erroFatal = traduzirErroTransporte(e),
                )
            false
        }
    }

    private suspend fun executarLoopRecepcao() {
        try {
            while (kotlinx.coroutines.currentCoroutineContext().isActive) {
                val evento =
                    try {
                        cliente.receberEventoTela(esperaEventoMs)
                    } catch (e: ErroTransporte) {
                        if (e.codigo == CodigoErroTransporte.DESCONECTADO) {
                            tratarEncerramento("conexao_perdida")
                        } else {
                            tratarErroFatal(traduzirErroTransporte(e))
                        }
                        break
                    }
                if (evento == null) {
                    yield()
                    continue
                }
                if (!processarEvento(evento)) break
            }
        } catch (_: CancellationException) {
            // Encerrado localmente por `fechar()`.
        }
    }

    /** Processa um evento recebido (retorna `false` se a sessão terminou). */
    internal fun processarEvento(evento: EventoTela): Boolean {
        return when (evento) {
            is EventoTela.Quadro -> {
                if (!dimensoesValidas(evento.largura, evento.altura)) {
                    tratarErroFatal("Quadro recebido com dimensões acima do limite (${MAX_DIMENSAO_TELA} px).")
                    return false
                }
                val aplicado =
                    superficie.aplicarQuadro(
                        largura = evento.largura,
                        altura = evento.altura,
                        completo = evento.completo,
                        tiles = evento.tiles,
                    )
                if (!aplicado) {
                    tratarErroFatal("Não foi possível decodificar um bloco de imagem recebido do PC.")
                    return false
                }
                // Backpressure real: só envia ACK depois de decodificar e aplicar no Bitmap!
                try {
                    cliente.enviarAckTela(evento.geracao)
                } catch (e: ErroTransporte) {
                    if (e.codigo == CodigoErroTransporte.DESCONECTADO) {
                        tratarEncerramento("conexao_perdida")
                        return false
                    }
                }
                val atual = _estado.value
                _estado.value =
                    atual.copy(
                        largura = evento.largura,
                        altura = evento.altura,
                        geracaoQuadro = evento.geracao,
                    )
                true
            }
            is EventoTela.Estado -> {
                val atual = _estado.value
                val novoModo = ModoTelaRemota.deProtocolo(evento.modo)
                if (novoModo == ModoTelaRemota.CONTROLAR && !elevacaoSolicitada && atual.modo != ModoTelaRemota.CONTROLAR) {
                    // Fail-closed: ignora modo "controlar" não solicitado localmente!
                    _estado.value = atual.copy(monitorAtivo = evento.monitorAtivo.ifBlank { atual.monitorAtivo })
                    return true
                }
                val modoEfetivo =
                    if (novoModo == ModoTelaRemota.CONTROLAR) {
                        elevacaoSolicitada = false
                        ModoTelaRemota.CONTROLAR
                    } else {
                        elevacaoSolicitada = false
                        ModoTelaRemota.SOMENTE_VER
                    }
                val avisoNovo =
                    when {
                        modoEfetivo == ModoTelaRemota.CONTROLAR -> null
                        evento.motivo != null -> mensagemMotivoEstado(evento.motivo)
                        else -> atual.aviso
                    }
                _estado.value =
                    atual.copy(
                        modo = modoEfetivo,
                        monitorAtivo = evento.monitorAtivo.ifBlank { atual.monitorAtivo },
                        aviso = avisoNovo,
                    )
                true
            }
            is EventoTela.Erro -> {
                val atual = _estado.value
                _estado.value =
                    atual.copy(aviso = mensagemCodigoHospedeiro(evento.codigo, evento.mensagem))
                true
            }
            is EventoTela.Encerrada -> {
                tratarEncerramento(evento.motivo)
                false
            }
        }
    }

    /** Prepara o payload canônico (`atelier-tela-controlar-v1\0`) para o `BiometricPrompt` assinar. */
    suspend fun prepararPedidoElevacao(): PedidoElevacaoTela? {
        val est = _estado.value
        if (est.fase != FaseTelaRemota.ATIVA || est.sessaoId.isBlank()) return null
        return withContext(io) {
            ElevacaoTelaP256.prepararPedido(
                sessaoId = est.sessaoId,
                hospedeiroDeviceId = est.hospedeiroDeviceId,
                companionDeviceId = est.companionDeviceId,
                agoraUnix = relogioUnix(),
                geradorNonce = geradorNonce,
                gerarMensagem = cliente::mensagemElevarControleTela,
            )
        }
    }

    /** Envia o pedido de elevação assinado com ECDSA P-256 para o hospedeiro. */
    suspend fun enviarElevacaoAssinada(assinatura: AssinaturaElevacaoTela): Boolean {
        if (_estado.value.fase != FaseTelaRemota.ATIVA) return false
        elevacaoSolicitada = true
        return try {
            withContext(io) {
                cliente.elevarControleTela(
                    nonceCliente = assinatura.nonceCliente,
                    expiraEm = assinatura.expiraEm,
                    chavePubSpkiB64 = assinatura.chavePubSpkiB64,
                    assinaturaDerB64 = assinatura.assinaturaDerB64,
                )
            }
            true
        } catch (e: ErroTransporte) {
            elevacaoSolicitada = false
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
            false
        }
    }

    /** Volta manualmente para `Somente ver`. */
    suspend fun rebaixarParaVer() {
        elevacaoSolicitada = false
        if (_estado.value.fase != FaseTelaRemota.ATIVA) return
        try {
            withContext(io) { cliente.rebaixarVerTela() }
            _estado.value = _estado.value.copy(modo = ModoTelaRemota.SOMENTE_VER, aviso = null)
        } catch (e: ErroTransporte) {
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
        }
    }

    suspend fun trocarMonitor(monitorId: String) {
        if (_estado.value.fase != FaseTelaRemota.ATIVA) return
        try {
            withContext(io) { cliente.trocarMonitorTela(monitorId) }
        } catch (e: ErroTransporte) {
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
        }
    }

    /** Envia clique esquerdo preciso (`mouseMove` + botão 0 pressionado + solto). Bloqueado em `Somente ver`. */
    suspend fun enviarCliqueEsquerdo(xNorm: Float, yNorm: Float): Boolean =
        enviarClique(BOTAO_ESQUERDO, xNorm, yNorm)

    /** Envia clique direito (`mouseMove` + botão 2 pressionado + solto). Bloqueado em `Somente ver`. */
    suspend fun enviarCliqueDireito(xNorm: Float, yNorm: Float): Boolean =
        enviarClique(BOTAO_DIREITO, xNorm, yNorm)

    private suspend fun enviarClique(botao: Int, xNorm: Float, yNorm: Float): Boolean {
        if (!podeEnviarEntrada()) return false
        val x = xNorm.coerceIn(0f, 1f)
        val y = yNorm.coerceIn(0f, 1f)
        return try {
            withContext(io) {
                cliente.enviarMouseMoveTela(x, y)
                cliente.enviarMouseBotaoTela(botao, true, x, y)
                cliente.enviarMouseBotaoTela(botao, false, x, y)
            }
            true
        } catch (e: ErroTransporte) {
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
            false
        }
    }

    suspend fun enviarRoda(dx: Int, dy: Int): Boolean {
        if (!podeEnviarEntrada()) return false
        return try {
            withContext(io) { cliente.enviarRodaTela(dx, dy) }
            true
        } catch (e: ErroTransporte) {
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
            false
        }
    }

    suspend fun enviarTeclaEspecial(codigo: String, mods: Int = 0): Boolean {
        if (!podeEnviarEntrada() || codigo.isBlank()) return false
        return try {
            withContext(io) {
                cliente.enviarTeclaTela(codigo, true, mods)
                cliente.enviarTeclaTela(codigo, false, mods)
            }
            true
        } catch (e: ErroTransporte) {
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
            false
        }
    }

    suspend fun enviarColarTexto(texto: String): Boolean {
        if (!podeEnviarEntrada() || texto.isEmpty()) return false
        return try {
            withContext(io) { cliente.enviarColarTextoTela(texto) }
            true
        } catch (e: ErroTransporte) {
            _estado.value = _estado.value.copy(aviso = traduzirErroTransporte(e))
            false
        }
    }

    fun definirAviso(mensagem: String?) {
        _estado.value = _estado.value.copy(aviso = mensagem)
    }

    /** Encerra a sessão, cancela a recepção, limpa/recicla o Bitmap e volta ao modo seguro. */
    fun fechar() {
        val job = loopJob
        loopJob = null
        job?.cancel()
        elevacaoSolicitada = false
        try {
            cliente.fecharTelaRemota()
        } catch (_: Throwable) {
            // Best-effort ao encerrar.
        }
        superficie.limpar()
        _estado.value =
            EstadoTelaRemota(
                fase = FaseTelaRemota.ENCERRADA,
                modo = ModoTelaRemota.SOMENTE_VER,
            )
    }

    private fun podeEnviarEntrada(): Boolean {
        val est = _estado.value
        return est.fase == FaseTelaRemota.ATIVA && est.modo == ModoTelaRemota.CONTROLAR
    }

    private fun tratarEncerramento(motivo: String) {
        elevacaoSolicitada = false
        superficie.limpar()
        _estado.value =
            _estado.value.copy(
                fase = FaseTelaRemota.ENCERRADA,
                modo = ModoTelaRemota.SOMENTE_VER,
                erroFatal = mensagemMotivoEncerramento(motivo),
            )
    }

    private fun tratarErroFatal(mensagem: String) {
        elevacaoSolicitada = false
        superficie.limpar()
        _estado.value =
            _estado.value.copy(
                fase = FaseTelaRemota.ERRO,
                modo = ModoTelaRemota.SOMENTE_VER,
                erroFatal = mensagem,
            )
    }

    companion object {
        const val MAX_DIMENSAO_TELA = 8192
        const val MAX_PIXELS_TELA = 8192L * 4320L
        const val BOTAO_ESQUERDO = 0
        const val BOTAO_DIREITO = 2

        fun dimensoesValidas(largura: Int, altura: Int): Boolean =
            largura in 1..MAX_DIMENSAO_TELA &&
                altura in 1..MAX_DIMENSAO_TELA &&
                largura.toLong() * altura.toLong() <= MAX_PIXELS_TELA

        fun traduzirErroTransporte(e: ErroTransporte): String {
            if (e.codigo == CodigoErroTransporte.TELA_RECUSADA) {
                val bruto = e.message.orEmpty()
                val codigo = bruto.substringBefore(':').trim()
                val detalhe = bruto.substringAfter(':', "").trim()
                return mensagemCodigoHospedeiro(codigo, detalhe.ifEmpty { bruto })
            }
            return GerenciadorTransporte.mensagemParaUsuario(e)
        }

        fun mensagemCodigoHospedeiro(codigo: String, fallback: String = ""): String =
            when (codigo.trim()) {
                "tela_desabilitada" ->
                    "O Portal de Tela está desligado neste PC. Ative-o no Atelier do computador (Rede → Portal de Tela)."
                "companion_nao_permitido",
                "companion_nao_autorizado" ->
                    "Este celular ainda não foi autorizado a ver a tela deste PC. Libere-o em Rede → Portal de Tela no computador."
                "chave_p256_nao_fixada" ->
                    "A chave biométrica P-256 deste celular ainda não foi fixada neste PC. Aprove uma permissão biométrica primeiro ou pareie novamente."
                "chave_p256_divergente",
                "chave_p256_invalida" ->
                    "A chave biométrica deste celular não corresponde à fixada no PC."
                "assinatura_ausente",
                "assinatura_invalida" ->
                    "A confirmação biométrica não foi aceita pelo PC. Tente novamente."
                "elevacao_expirada" ->
                    "O pedido de controle expirou (verifique se o relógio do celular e do PC estão sincronizados)."
                "replay_nonce" ->
                    "Este pedido de controle já foi utilizado. Tente novamente."
                "controle_nao_permitido" ->
                    "O controle remoto está desligado neste PC (apenas visualização liberada)."
                "backend_tela_indisponivel" ->
                    "Este PC não tem suporte de captura de tela disponível na sessão gráfica atual."
                "limite_sessoes_tela" ->
                    "Este PC já atingiu o limite de sessões de tela simultâneas."
                "controle_remoto_bloqueado" ->
                    "O bloqueio de controle remoto (kill-switch) está ligado neste PC."
                "tela_bloqueada" ->
                    "A tela deste PC está trancada. Desbloqueie o computador para ver a tela."
                "config_tela_invalida" ->
                    "A configuração do Portal de Tela no PC foi bloqueada por segurança (selo inválido)."
                "texto_com_controle" ->
                    "Quebras de linha e caracteres de controle não podem ser colados. Envie texto simples e use a tecla Enter se precisar."
                else -> fallback.ifBlank { "O PC recusou a operação ($codigo)." }
            }

        fun mensagemMotivoEstado(motivo: String): String =
            when (motivo.trim()) {
                "inatividade" ->
                    "Controle encerrado após 2 min sem interação. O visor voltou para Somente ver."
                "pedido_cliente" -> "Voltou para Somente ver."
                "controle_desabilitado" ->
                    "O controle remoto foi desativado no PC. O visor voltou para Somente ver."
                "backend_entrada_indisponivel" ->
                    "O PC não conseguiu inicializar a entrada remota. Voltou para Somente ver."
                else -> mensagemCodigoHospedeiro(motivo)
            }

        fun mensagemMotivoEncerramento(motivo: String): String =
            when (motivo.trim()) {
                "cliente_fechou", "cliente_encerrou" -> "Sessão encerrada."
                "ociosidade" -> "Sessão encerrada por inatividade."
                "conexao_perdida" -> "A conexão com a tela do PC foi interrompida."
                "rede_pausada" -> "A Rede Pessoal foi pausada no PC."
                "dispositivo_revogado" -> "Este dispositivo foi revogado na Rede Pessoal."
                "sessao_derrubada", "servidor_encerrou" -> "A sessão foi encerrada pelo PC."
                else -> mensagemCodigoHospedeiro(motivo)
            }
    }
}
