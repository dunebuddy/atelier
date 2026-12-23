package br.com.atelier.companion.ui.screens

import android.os.CancellationSignal
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.platform.network.ControladorTelaRemota
import br.com.atelier.companion.platform.network.EstadoTelaRemota
import br.com.atelier.companion.platform.network.FaseTelaRemota
import br.com.atelier.companion.platform.network.GeometriaTelaRemota
import br.com.atelier.companion.platform.network.ModoTelaRemota
import br.com.atelier.companion.platform.network.SuperficieBitmapAndroid
import br.com.atelier.companion.platform.network.ViewportTelaRemota
import br.com.atelier.companion.platform.security.ChaveBiometricaPermissao
import br.com.atelier.companion.platform.security.ElevacaoTelaP256
import br.com.atelier.companion.theme.*
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch

private data class FeedbackToque(
    val id: Long,
    val x: Float,
    val y: Float,
    val direito: Boolean,
)

private data class TeclaRapida(val rotulo: String, val codigo: String)

private val TECLAS_ESPECIAIS =
    listOf(
        TeclaRapida("Enter", "Enter"),
        TeclaRapida("Esc", "Escape"),
        TeclaRapida("Tab", "Tab"),
        TeclaRapida("⌫", "Backspace"),
        TeclaRapida("←", "ArrowLeft"),
        TeclaRapida("↑", "ArrowUp"),
        TeclaRapida("↓", "ArrowDown"),
        TeclaRapida("→", "ArrowRight"),
        TeclaRapida("Espaço", "Space"),
    )

/**
 * Visor em tela cheia do Portal Remoto de Tela (`#150`), sobre `CANAL_TELA = 0x03`.
 *
 * - Nasce sempre em `Somente ver` (pinça/zoom 1×..5× + arrastar, zero envio de entrada).
 * - Tocar em `Controlar` dispara `BiometricPrompt` ECDSA P-256 sobre `mensagemElevarControleTela`.
 * - Em `Controlar`: 1 toque curto = clique esquerdo preciso; toque longo = clique direito;
 *   `Colar texto…` e barra de teclas especiais disponíveis na barra do topo.
 */
@Composable
fun TelaRemotaScreen(
    sessao: Sessao,
    parDeviceId: String?,
    parNome: String,
    onFechar: () -> Unit,
) {
    BackHandler { onFechar() }

    val contexto = LocalContext.current
    val escopo = rememberCoroutineScope()
    val chaveBiometrica = remember { ChaveBiometricaPermissao() }
    var erroPreCondicao by remember { mutableStateOf<String?>(null) }
    val controlador =
        remember(parDeviceId) {
            try {
                sessao.criarControladorTela()
            } catch (_: Throwable) {
                null
            }
        }
    val fluxoFallback = remember { MutableStateFlow(EstadoTelaRemota(fase = FaseTelaRemota.ERRO)) }
    val estado by (controlador?.estado ?: fluxoFallback).collectAsState()

    var sinalBiometria by remember { mutableStateOf<CancellationSignal?>(null) }
    var tentativaConexao by remember { mutableIntStateOf(0) }
    var mostrarDialogoColar by remember { mutableStateOf(false) }
    var mostrarTeclado by remember { mutableStateOf(false) }
    var viewport by remember { mutableStateOf(ViewportTelaRemota()) }
    var tamanhoCanvas by remember { mutableStateOf(IntSize.Zero) }
    var feedbackToque by remember { mutableStateOf<FeedbackToque?>(null) }

    LaunchedEffect(parDeviceId, tentativaConexao) {
        erroPreCondicao = null
        viewport = ViewportTelaRemota()
        val ctrl = controlador
        if (ctrl == null) {
            erroPreCondicao = "O transporte nativo não está disponível neste aparelho."
            return@LaunchedEffect
        }
        val credenciais = sessao.credenciaisTelaRemota()
        if (credenciais == null) {
            erroPreCondicao =
                "Pareie este celular com um PC para abrir o Portal Remoto de Tela."
            return@LaunchedEffect
        }
        val (estadoJson, companionDeviceId) = credenciais
        ctrl.abrir(
            escopo = escopo,
            estadoJson = estadoJson,
            companionDeviceId = companionDeviceId,
            parDeviceId = parDeviceId,
            larguraMax = 1280,
            fpsMax = 15,
        )
    }

    // Se saiu de Controlar (decay 2 min ou rebaixamento), fecha teclado e diálogo de colar.
    LaunchedEffect(estado.modo) {
        if (estado.modo != ModoTelaRemota.CONTROLAR) {
            mostrarTeclado = false
            mostrarDialogoColar = false
        }
    }

    DisposableEffect(controlador) {
        onDispose {
            sinalBiometria?.cancel()
            sinalBiometria = null
            controlador?.fechar()
        }
    }

    fun alternarModoControle() {
        val ctrl = controlador ?: return
        if (estado.modo == ModoTelaRemota.CONTROLAR) {
            escopo.launch { ctrl.rebaixarParaVer() }
            return
        }
        escopo.launch {
            val pedido = ctrl.prepararPedidoElevacao() ?: return@launch
            sinalBiometria?.cancel()
            sinalBiometria =
                ElevacaoTelaP256.autenticarEAssinar(
                    contexto = contexto,
                    chave = chaveBiometrica,
                    nomePc = parNome,
                    pedido = pedido,
                    aoAssinar = { assinatura ->
                        escopo.launch { ctrl.enviarElevacaoAssinada(assinatura) }
                    },
                    aoFalhar = { msg -> ctrl.definirAviso(msg) },
                    aoCancelar = {},
                )
        }
    }

    val emControle = estado.fase == FaseTelaRemota.ATIVA && estado.modo == ModoTelaRemota.CONTROLAR
    val erroFinal = erroPreCondicao ?: estado.erroFatal

    Surface(
        modifier = Modifier.fillMaxSize().testTag("tela_remota"),
        color = Color(0xFF0B0D10),
    ) {
        Column(Modifier.fillMaxSize()) {
            BarraTopoTelaRemota(
                parNome = parNome,
                estado = estado,
                emControle = emControle,
                tecladoAberto = mostrarTeclado,
                aoTrocarMonitor = { id -> escopo.launch { controlador?.trocarMonitor(id) } },
                aoAlternarModo = ::alternarModoControle,
                aoAbrirColar = { mostrarDialogoColar = true },
                aoAlternarTeclado = { mostrarTeclado = !mostrarTeclado },
                aoFechar = onFechar,
            )

            estado.aviso?.let { aviso ->
                Row(
                    modifier =
                        Modifier.fillMaxWidth()
                            .background(cores.atencao.copy(alpha = 0.22f))
                            .padding(horizontal = 12.dp, vertical = 8.dp)
                            .testTag("aviso_tela_remota"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        Icons.Outlined.Info,
                        contentDescription = null,
                        tint = cores.sobreAtencao,
                        modifier = Modifier.size(18.dp),
                    )
                    Text(
                        aviso,
                        modifier = Modifier.weight(1f),
                        style = tipos.labelMedium,
                        color = Color.White,
                    )
                    IconButton(
                        onClick = { controlador?.definirAviso(null) },
                        modifier = Modifier.size(28.dp),
                    ) {
                        Icon(
                            Icons.Outlined.Close,
                            contentDescription = "Dispensar aviso",
                            tint = Color.White.copy(alpha = 0.8f),
                            modifier = Modifier.size(16.dp),
                        )
                    }
                }
            }

            Box(
                modifier =
                    Modifier.weight(1f)
                        .fillMaxWidth()
                        .clipToBounds()
                        .onSizeChanged { tamanhoCanvas = it },
                contentAlignment = Alignment.Center,
            ) {
                when {
                    erroPreCondicao != null ||
                        estado.fase == FaseTelaRemota.ERRO ||
                        estado.fase == FaseTelaRemota.ENCERRADA -> {
                        CartaoStatusTelaRemota(
                            mensagem = erroFinal ?: "Sessão encerrada.",
                            podeTentarNovamente = erroPreCondicao == null && controlador != null,
                            aoTentarNovamente = { tentativaConexao++ },
                            aoFechar = onFechar,
                        )
                    }
                    estado.fase == FaseTelaRemota.CONECTANDO || estado.fase == FaseTelaRemota.OCIOSA -> {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                            modifier = Modifier.padding(24.dp),
                        ) {
                            CircularProgressIndicator(color = cores.primary)
                            Text(
                                "Conectando à tela de $parNome…",
                                style = tipos.bodyMedium,
                                color = Color.White.copy(alpha = 0.85f),
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                    else -> {
                        val superficie = controlador?.superficie as? SuperficieBitmapAndroid
                        val geracaoAtual = estado.geracaoQuadro
                        val imgLargura = estado.largura
                        val imgAltura = estado.altura
                        val viewConfig = LocalViewConfiguration.current

                        val emControleAtual by rememberUpdatedState(emControle)
                        val viewportAtual by rememberUpdatedState(viewport)
                        val tamanhoAtual by rememberUpdatedState(tamanhoCanvas)
                        val dimsAtuais by rememberUpdatedState(imgLargura to imgAltura)

                        Box(
                            modifier =
                                Modifier.fillMaxSize()
                                    .testTag("canvas_tela_remota")
                                    .pointerInput(controlador) {
                                        awaitEachGesture {
                                            val down = awaitFirstDown(requireUnconsumed = false)
                                            val inicioPos = down.position
                                            val inicioTempo = down.uptimeMillis
                                            val slop = viewConfig.touchSlop
                                            val prazoLongo = viewConfig.longPressTimeoutMillis.coerceAtLeast(450L)
                                            var arrastou = false
                                            var multitoque = false
                                            var longoDisparado = false

                                            while (true) {
                                                val ev = awaitPointerEvent()
                                                val ativos = ev.changes.filter { it.pressed }
                                                if (ativos.isEmpty()) break

                                                if (ativos.size >= 2) {
                                                    multitoque = true
                                                    arrastou = true
                                                    val zoomDelta = ev.calculateZoom()
                                                    val panDelta = ev.calculatePan()
                                                    val (iw, ih) = dimsAtuais
                                                    viewport =
                                                        GeometriaTelaRemota.aplicarTransformacao(
                                                            atual = viewportAtual,
                                                            fatorZoom = zoomDelta,
                                                            deltaPanX = panDelta.x,
                                                            deltaPanY = panDelta.y,
                                                            containerLargura = tamanhoAtual.width.toFloat(),
                                                            containerAltura = tamanhoAtual.height.toFloat(),
                                                            imagemLargura = iw,
                                                            imagemAltura = ih,
                                                        )
                                                    ev.changes.forEach { if (it.positionChanged()) it.consume() }
                                                } else {
                                                    val ch = ativos.first()
                                                    val dist = (ch.position - inicioPos).getDistance()
                                                    if (dist > slop) arrastou = true

                                                    if (arrastou) {
                                                        val panDelta = ev.calculatePan()
                                                        val (iw, ih) = dimsAtuais
                                                        viewport =
                                                            GeometriaTelaRemota.aplicarTransformacao(
                                                                atual = viewportAtual,
                                                                fatorZoom = 1f,
                                                                deltaPanX = panDelta.x,
                                                                deltaPanY = panDelta.y,
                                                                containerLargura = tamanhoAtual.width.toFloat(),
                                                                containerAltura = tamanhoAtual.height.toFloat(),
                                                                imagemLargura = iw,
                                                                imagemAltura = ih,
                                                            )
                                                        if (ch.positionChanged()) ch.consume()
                                                    } else if (
                                                        !multitoque &&
                                                            !longoDisparado &&
                                                            emControleAtual &&
                                                            ch.uptimeMillis - inicioTempo >= prazoLongo
                                                    ) {
                                                        longoDisparado = true
                                                        val (iw, ih) = dimsAtuais
                                                        val coord =
                                                            GeometriaTelaRemota.converterToqueParaNormalizado(
                                                                toqueX = inicioPos.x,
                                                                toqueY = inicioPos.y,
                                                                containerLargura = tamanhoAtual.width.toFloat(),
                                                                containerAltura = tamanhoAtual.height.toFloat(),
                                                                imagemLargura = iw,
                                                                imagemAltura = ih,
                                                                viewport = viewportAtual,
                                                            )
                                                        if (coord != null) {
                                                            feedbackToque =
                                                                FeedbackToque(
                                                                    id = System.nanoTime(),
                                                                    x = inicioPos.x,
                                                                    y = inicioPos.y,
                                                                    direito = true,
                                                                )
                                                            escopo.launch {
                                                                controlador?.enviarCliqueDireito(
                                                                    coord.x,
                                                                    coord.y,
                                                                )
                                                            }
                                                        }
                                                    }
                                                }
                                            }

                                            // 1 toque curto em Controlar: clique esquerdo preciso!
                                            if (!arrastou && !multitoque && !longoDisparado && emControleAtual) {
                                                val (iw, ih) = dimsAtuais
                                                val coord =
                                                    GeometriaTelaRemota.converterToqueParaNormalizado(
                                                        toqueX = inicioPos.x,
                                                        toqueY = inicioPos.y,
                                                        containerLargura = tamanhoAtual.width.toFloat(),
                                                        containerAltura = tamanhoAtual.height.toFloat(),
                                                        imagemLargura = iw,
                                                        imagemAltura = ih,
                                                        viewport = viewportAtual,
                                                    )
                                                if (coord != null) {
                                                    feedbackToque =
                                                        FeedbackToque(
                                                            id = System.nanoTime(),
                                                            x = inicioPos.x,
                                                            y = inicioPos.y,
                                                            direito = false,
                                                        )
                                                    escopo.launch {
                                                        controlador?.enviarCliqueEsquerdo(
                                                            coord.x,
                                                            coord.y,
                                                        )
                                                    }
                                                }
                                            }
                                        }
                                    },
                        ) {
                            Canvas(
                                modifier =
                                    Modifier.fillMaxSize().graphicsLayer(
                                        scaleX = viewport.zoom,
                                        scaleY = viewport.zoom,
                                        translationX = viewport.panX,
                                        translationY = viewport.panY,
                                    )
                            ) {
                                // Lê geracaoAtual para invalidar o Canvas a cada novo quadro aplicado.
                                if (geracaoAtual >= 0L && superficie != null) {
                                    superficie.comBitmap { bmp ->
                                        if (bmp != null && !bmp.isRecycled) {
                                            val fit =
                                                GeometriaTelaRemota.retanguloFit(
                                                    containerLargura = size.width,
                                                    containerAltura = size.height,
                                                    imagemLargura = bmp.width,
                                                    imagemAltura = bmp.height,
                                                )
                                            if (fit != null) {
                                                drawImage(
                                                    image = bmp.asImageBitmap(),
                                                    dstOffset =
                                                        IntOffset(
                                                            fit.left.roundToInt(),
                                                            fit.top.roundToInt(),
                                                        ),
                                                    dstSize =
                                                        IntSize(
                                                            fit.width.roundToInt().coerceAtLeast(1),
                                                            fit.height.roundToInt().coerceAtLeast(1),
                                                        ),
                                                )
                                            }
                                        }
                                    }
                                }
                            }

                            feedbackToque?.let { toque ->
                                RippleToqueOverlay(toque) {
                                    if (feedbackToque?.id == toque.id) feedbackToque = null
                                }
                            }

                            if (viewport.ampliado) {
                                FilledTonalButton(
                                    onClick = { viewport = ViewportTelaRemota() },
                                    modifier =
                                        Modifier.align(Alignment.BottomEnd)
                                            .padding(14.dp)
                                            .testTag("btn_tela_resetar_zoom"),
                                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                                ) {
                                    Icon(
                                        Icons.Outlined.ZoomOutMap,
                                        contentDescription = null,
                                        modifier = Modifier.size(16.dp),
                                    )
                                    Spacer(Modifier.width(6.dp))
                                    Text(
                                        String.format("%.1f× · Resetar zoom", viewport.zoom),
                                        style = tipos.labelMedium,
                                    )
                                }
                            }
                        }
                    }
                }
            }

            if (mostrarTeclado && emControle) {
                BarraTeclasEspeciais { codigo ->
                    escopo.launch { controlador?.enviarTeclaEspecial(codigo) }
                }
            }
        }
    }

    if (mostrarDialogoColar && emControle) {
        DialogoColarTextoTela(
            aoEnviar = { texto ->
                mostrarDialogoColar = false
                escopo.launch { controlador?.enviarColarTexto(texto) }
            },
            aoFechar = { mostrarDialogoColar = false },
        )
    }
}

@Composable
private fun BarraTopoTelaRemota(
    parNome: String,
    estado: EstadoTelaRemota,
    emControle: Boolean,
    tecladoAberto: Boolean,
    aoTrocarMonitor: (String) -> Unit,
    aoAlternarModo: () -> Unit,
    aoAbrirColar: () -> Unit,
    aoAlternarTeclado: () -> Unit,
    aoFechar: () -> Unit,
) {
    var menuMonitores by remember { mutableStateOf(false) }
    val monitorAtual = estado.monitores.find { it.id == estado.monitorAtivo }
    val ativa = estado.fase == FaseTelaRemota.ATIVA

    Row(
        modifier =
            Modifier.fillMaxWidth()
                .background(cores.frame)
                .padding(horizontal = 8.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Column(Modifier.weight(1f).padding(start = 6.dp)) {
            Text(
                parNome,
                style = tipos.titleMedium,
                color = cores.textPrimary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (estado.monitores.size > 1 && ativa) {
                Box {
                    TextButton(
                        onClick = { menuMonitores = true },
                        contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
                        modifier = Modifier.height(24.dp).testTag("btn_tela_monitor"),
                    ) {
                        Text(
                            monitorAtual?.nome ?: estado.monitorAtivo,
                            style = tipos.labelSmall,
                            color = cores.link,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Icon(
                            Icons.Outlined.ArrowDropDown,
                            contentDescription = "Trocar monitor",
                            tint = cores.link,
                            modifier = Modifier.size(16.dp),
                        )
                    }
                    DropdownMenu(
                        expanded = menuMonitores,
                        onDismissRequest = { menuMonitores = false },
                    ) {
                        estado.monitores.forEach { m ->
                            DropdownMenuItem(
                                text = {
                                    Text(
                                        "${m.nome} (${m.largura}×${m.altura})",
                                        style = tipos.bodyMedium,
                                    )
                                },
                                leadingIcon = {
                                    if (m.id == estado.monitorAtivo) {
                                        Icon(Icons.Outlined.Check, null, tint = cores.primary)
                                    }
                                },
                                onClick = {
                                    menuMonitores = false
                                    if (m.id != estado.monitorAtivo) aoTrocarMonitor(m.id)
                                },
                            )
                        }
                    }
                }
            }
        }

        if (ativa) {
            val fundoBadge =
                if (emControle) cores.sobreAtencao.copy(alpha = 0.2f) else cores.surfaceInset
            val bordaBadge = if (emControle) cores.sobreAtencao else cores.outlineStrong
            val corTexto = if (emControle) cores.sobreAtencao else cores.textPrimary
            Surface(
                onClick = aoAlternarModo,
                shape = RoundedCornerShape(999.dp),
                color = fundoBadge,
                modifier =
                    Modifier.border(1.dp, bordaBadge, RoundedCornerShape(999.dp))
                        .testTag("btn_tela_modo"),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Icon(
                        if (emControle) Icons.Outlined.TouchApp else Icons.Outlined.Visibility,
                        contentDescription = null,
                        tint = corTexto,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        if (emControle) "Controlar" else "Somente ver",
                        style = tipos.labelMedium,
                        color = corTexto,
                    )
                }
            }

            IconButton(
                onClick = aoAbrirColar,
                enabled = emControle,
                modifier = Modifier.testTag("btn_tela_colar"),
            ) {
                Icon(
                    Icons.Outlined.ContentPaste,
                    contentDescription = "Colar texto",
                    tint = if (emControle) cores.textPrimary else cores.textSecondary.copy(alpha = 0.4f),
                )
            }

            IconButton(
                onClick = aoAlternarTeclado,
                enabled = emControle,
                modifier = Modifier.testTag("btn_tela_teclado"),
            ) {
                Icon(
                    Icons.Outlined.Keyboard,
                    contentDescription = "Teclas especiais",
                    tint =
                        when {
                            !emControle -> cores.textSecondary.copy(alpha = 0.4f)
                            tecladoAberto -> cores.primary
                            else -> cores.textPrimary
                        },
                )
            }
        }

        IconButton(onClick = aoFechar, modifier = Modifier.testTag("btn_tela_fechar")) {
            Icon(Icons.Outlined.Close, contentDescription = "Fechar tela remota", tint = cores.textPrimary)
        }
    }
}

@Composable
private fun BarraTeclasEspeciais(aoEnviarTecla: (String) -> Unit) {
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .background(cores.frame)
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = 10.dp, vertical = 8.dp)
                .testTag("barra_teclas_tela"),
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        TECLAS_ESPECIAIS.forEach { tecla ->
            OutlinedButton(
                onClick = { aoEnviarTecla(tecla.codigo) },
                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                modifier = Modifier.height(36.dp),
            ) {
                Text(tecla.rotulo, style = tipos.labelMedium)
            }
        }
    }
}

@Composable
private fun RippleToqueOverlay(toque: FeedbackToque, aoTerminar: () -> Unit) {
    val progresso = remember(toque.id) { Animatable(0f) }
    LaunchedEffect(toque.id) {
        progresso.animateTo(1f, animationSpec = tween(durationMillis = 320))
        aoTerminar()
    }
    val corBase = if (toque.direito) cores.sobreAtencao else cores.primary
    Canvas(Modifier.fillMaxSize()) {
        val p = progresso.value
        val raio = (10f + 26f * p) * density
        val alfa = (1f - p).coerceIn(0f, 1f)
        drawCircle(
            color = corBase.copy(alpha = alfa * 0.35f),
            radius = raio,
            center = Offset(toque.x, toque.y),
        )
        drawCircle(
            color = corBase.copy(alpha = alfa * 0.9f),
            radius = raio,
            center = Offset(toque.x, toque.y),
            style = Stroke(width = 2.dp.toPx()),
        )
    }
}

@Composable
private fun DialogoColarTextoTela(aoEnviar: (String) -> Unit, aoFechar: () -> Unit) {
    var texto by remember { mutableStateOf("") }
    val temQuebra = texto.any { it == '\n' || it == '\r' }
    AlertDialog(
        onDismissRequest = aoFechar,
        containerColor = cores.surfaceRaised,
        title = { Text("Colar texto no PC", style = tipos.headlineSmall) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = texto,
                    onValueChange = { texto = it },
                    placeholder = { Text("Digite ou cole o texto…") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth().testTag("campo_colar_tela"),
                )
                if (temQuebra) {
                    Text(
                        "Quebras de linha são removidas ao enviar; use a tecla Enter no teclado se precisar confirmar.",
                        style = tipos.labelMedium,
                        color = cores.sobreAtencao,
                    )
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = {
                    val limpo = texto.replace("\r", "").replace("\n", " ")
                    if (limpo.isNotEmpty()) aoEnviar(limpo)
                },
                enabled = texto.replace("\r", "").replace("\n", "").isNotEmpty(),
                modifier = Modifier.testTag("btn_confirmar_colar_tela"),
            ) {
                Text("Enviar")
            }
        },
        dismissButton = { TextButton(onClick = aoFechar) { Text("Cancelar") } },
    )
}

@Composable
private fun CartaoStatusTelaRemota(
    mensagem: String,
    podeTentarNovamente: Boolean,
    aoTentarNovamente: () -> Unit,
    aoFechar: () -> Unit,
) {
    Column(
        modifier =
            Modifier.padding(24.dp)
                .clip(formas.medium)
                .background(cores.surfaceRaised)
                .border(1.dp, cores.outlineStrong, formas.medium)
                .padding(20.dp)
                .testTag("cartao_status_tela"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(
            Icons.Outlined.DesktopAccessDisabled,
            contentDescription = null,
            tint = cores.textSecondary,
            modifier = Modifier.size(32.dp),
        )
        Text(
            mensagem,
            style = tipos.bodyMedium,
            color = cores.textPrimary,
            textAlign = TextAlign.Center,
        )
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (podeTentarNovamente) {
                Button(onClick = aoTentarNovamente) { Text("Tentar novamente") }
            }
            OutlinedButton(onClick = aoFechar) { Text("Fechar") }
        }
    }
}
