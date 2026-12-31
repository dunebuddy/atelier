package br.com.atelier.companion.ui.screens

import android.annotation.SuppressLint
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.automirrored.outlined.WrapText
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.arquivos.AcoesArquivoAndroid
import br.com.atelier.companion.platform.network.GeometriaTelaRemota
import br.com.atelier.companion.platform.network.ViewportTelaRemota
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
fun VisualizadorArquivoScreen(
    repo: CompanionRepository,
    caminho: String,
    atencao: () -> Unit,
    voltar: () -> Unit,
) {
    VisualizadorArquivoScreen(
        repo = repo,
        pedido = PedidoArquivo(caminho),
        atencao = atencao,
        voltar = voltar,
    )
}

@Composable
fun VisualizadorArquivoScreen(
    repo: CompanionRepository,
    pedido: PedidoArquivo,
    atencao: () -> Unit,
    voltar: () -> Unit,
    onAbrirOutroArquivo: ((PedidoArquivo) -> Unit)? = null,
) {
    BackHandler { voltar() }
    var recarregar by remember { mutableIntStateOf(0) }
    var quebrar by rememberSaveable { mutableStateOf(true) }
    val acoesTopo = buildList<Pair<String, () -> Unit>> {
        add("Atualizar arquivo" to { recarregar++ })
        add("Fechar arquivo" to voltar)
    }
    Surface(Modifier.fillMaxSize().testTag("tela_visualizador_arquivo")) {
        Column(Modifier.fillMaxSize()) {
            AcoesTopo(repo, pedido.nomeExibicao, voltar, atencao, acoesTopo)
            ConteudoVisualizadorArquivo(
                repo = repo,
                pedido = pedido,
                embutido = false,
                quebrarLinhas = quebrar,
                aoAlternarQuebra = { quebrar = !quebrar },
                gatilhoRecarregar = recarregar,
                onAbrirArquivo = onAbrirOutroArquivo,
                modifier = Modifier.weight(1f),
            )
        }
    }
}

private sealed interface EstadoCargaArquivo {
    data class Carregando(val progressoP0: Float? = null) : EstadoCargaArquivo
    data class Pronto(val arquivo: EntradaPastaTrabalho?, val diff: DiffUnificado?) : EstadoCargaArquivo
}

/**
 * Visualizador reutilizável de imagens (zoom/pan/salvar/compartilhar), SVG offline travado,
 * Markdown (Renderizado ↔ Código), texto/código e PDF/binários.
 * Funciona tanto em tela cheia ([VisualizadorArquivoScreen]) quanto embutido na aba `"arquivo"` da bancada.
 */
@Composable
fun ConteudoVisualizadorArquivo(
    repo: CompanionRepository,
    pedido: PedidoArquivo,
    modifier: Modifier = Modifier,
    embutido: Boolean = false,
    quebrarLinhas: Boolean = true,
    aoAlternarQuebra: (() -> Unit)? = null,
    gatilhoRecarregar: Int = 0,
    onAbrirArquivo: ((PedidoArquivo) -> Unit)? = null,
    onFallbackTelaRemota: (() -> Unit)? = null,
) {
    val contexto = LocalContext.current
    val clipboard = LocalClipboardManager.current
    val escopo = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    val suportaMidia by repo.suportaArquivoMidia.collectAsState()

    var quebrarLocal by rememberSaveable(pedido) { mutableStateOf(quebrarLinhas) }
    val quebrarEfetivo = if (aoAlternarQuebra != null) quebrarLinhas else quebrarLocal
    val alternarQuebra: () -> Unit = {
        if (aoAlternarQuebra != null) aoAlternarQuebra() else quebrarLocal = !quebrarLocal
    }

    var recarregarInterno by remember(pedido) { mutableIntStateOf(0) }
    val estado by
        produceState<EstadoCargaArquivo>(
            initialValue = EstadoCargaArquivo.Carregando(),
            pedido,
            gatilhoRecarregar,
            recarregarInterno,
        ) {
            value = EstadoCargaArquivo.Carregando(null)
            val arquivo =
                repo.abrirArquivo(
                    caminho = pedido.caminho,
                    origem = pedido.origem,
                    caminhoCitado = pedido.caminhoCitado,
                    abaId = pedido.abaId,
                    documentoCodigo = pedido.documentoCodigo,
                    aoProgredir = { p -> value = EstadoCargaArquivo.Carregando(p) },
                )
            val diff =
                if (pedido.origem == ORIGEM_PASTA_TRABALHO && arquivo != null) {
                    repo.abrirDiff(pedido.caminho)
                } else {
                    null
                }
            value = EstadoCargaArquivo.Pronto(arquivo, diff)
        }

    var abaDiff by rememberSaveable(pedido) { mutableIntStateOf(0) }
    // 0 = Renderizado/Visual, 1 = Código
    var modoVisual by rememberSaveable(pedido) { mutableIntStateOf(0) }
    var ocupandoAcao by remember { mutableStateOf(false) }

    fun avisar(mensagem: String) {
        escopo.launch {
            snackbar.currentSnackbarData?.dismiss()
            snackbar.showSnackbar(mensagem, duration = SnackbarDuration.Short)
        }
    }

    fun executarAcaoArquivo(acao: suspend () -> String?) {
        ocupandoAcao = true
        escopo.launch {
            try {
                acao()?.let(::avisar)
            } finally {
                ocupandoAcao = false
            }
        }
    }

    fun abrirLinkInterno(destino: String) {
        val cb = onAbrirArquivo ?: return
        val nome = destino.substringBefore('#').substringBefore('?').substringAfterLast('/').substringAfterLast('\\').ifBlank { destino }
        val usarDocumento = pedido.origem == ORIGEM_CITADO_NO_DOCUMENTO && !pedido.documentoCodigo.isNullOrBlank()
        cb(
            PedidoArquivo(
                caminho = nome,
                origem = if (usarDocumento) ORIGEM_CITADO_NO_DOCUMENTO else ORIGEM_CITADO_NA_CONVERSA,
                caminhoCitado = destino,
                documentoCodigo = if (usarDocumento) pedido.documentoCodigo else null,
                titulo = nome,
            )
        )
    }

    Box(modifier.fillMaxSize().testTag(if (embutido) "aba_conteudo_arquivo" else "conteudo_visualizador_arquivo")) {
        Column(Modifier.fillMaxSize()) {
            when (val st = estado) {
                is EstadoCargaArquivo.Carregando -> {
                    val p = st.progressoP0
                    if (p != null) {
                        LinearProgressIndicator(progress = { p }, modifier = Modifier.fillMaxWidth())
                    } else {
                        LinearProgressIndicator(Modifier.fillMaxWidth())
                    }
                    Box(Modifier.fillMaxSize().padding(margem), contentAlignment = Alignment.Center) {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            CircularProgressIndicator(Modifier.size(28.dp), strokeWidth = 2.5.dp)
                            Text(
                                if (p != null) {
                                    "Recebendo arquivo pela Rede Pessoal… ${(p * 100).toInt()}%"
                                } else {
                                    "Carregando ${pedido.nomeExibicao}…"
                                },
                                style = tipos.bodyMedium,
                                color = cores.textSecondary,
                            )
                        }
                    }
                }
                is EstadoCargaArquivo.Pronto -> {
                    val arquivo = st.arquivo
                    val diff = st.diff
                    if (arquivo == null) {
                        val descricao =
                            if (!suportaMidia && pedido.origem != ORIGEM_PASTA_TRABALHO) {
                                "Este dispositivo da Rede Pessoal ainda não suporta abrir este arquivo diretamente. Atualize o Atelier ou acompanhe pela tela remota."
                            } else {
                                "Não foi possível abrir ${pedido.nomeExibicao} pela Rede Pessoal."
                            }
                        Box(Modifier.fillMaxSize().padding(margem), contentAlignment = Alignment.Center) {
                            Surface(shape = formas.large, color = cores.surfaceRaised) {
                                Column(
                                    Modifier.padding(22.dp),
                                    verticalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    Text("Arquivo indisponível", style = tipos.titleLarge)
                                    Text(descricao, color = cores.textSecondary, style = tipos.bodyMedium)
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        OutlinedButton(onClick = { recarregarInterno++ }) {
                                            Icon(Icons.Outlined.Refresh, null, Modifier.size(18.dp))
                                            Spacer(Modifier.width(6.dp))
                                            Text("Tentar de novo")
                                        }
                                        if (onFallbackTelaRemota != null) {
                                            Button(onClick = onFallbackTelaRemota) {
                                                Text("Ver tela remota")
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        val tipo = remember(arquivo) { TipoArquivoMidia.classificar(arquivo) }
                        if (diff != null) {
                            ContextTabs(listOf("Alterações", "Arquivo"), abaDiff) { abaDiff = it }
                        }
                        if (diff != null && abaDiff == 0) {
                            BarraAcoesArquivo(
                                mostrarQuebra = true,
                                quebrar = quebrarEfetivo,
                                aoAlternarQuebra = alternarQuebra,
                                aoCopiar = null,
                                aoSalvar = null,
                                aoCompartilhar = null,
                                ocupando = ocupandoAcao,
                            )
                            UnifiedDiffViewer(diff, quebrarEfetivo)
                        } else {
                            when (tipo) {
                                TipoVisualizacaoArquivo.IMAGEM_RASTER -> {
                                    val salvarImagem: () -> Unit = {
                                        executarAcaoArquivo {
                                            val res = AcoesArquivoAndroid.salvarNoDispositivo(contexto, arquivo)
                                            res.getOrElse { it.message ?: "Não foi possível salvar a imagem." }
                                        }
                                    }
                                    val abrirImagemExterna: () -> Unit = {
                                        executarAcaoArquivo {
                                            val res = AcoesArquivoAndroid.abrirArquivoExterno(contexto, arquivo)
                                            res.exceptionOrNull()?.message
                                        }
                                    }
                                    BarraAcoesArquivo(
                                        tituloSecundario = arquivo.tamanho.ifBlank { null },
                                        aoSalvar = salvarImagem,
                                        aoCompartilhar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.compartilharArquivo(contexto, arquivo)
                                                res.exceptionOrNull()?.message
                                            }
                                        },
                                        ocupando = ocupandoAcao,
                                    )
                                    VisualizadorImagemZoom(
                                        arquivo = arquivo,
                                        ocupando = ocupandoAcao,
                                        aoAbrirExterno = abrirImagemExterna,
                                        aoSalvar = salvarImagem,
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                                TipoVisualizacaoArquivo.SVG -> {
                                    ContextTabs(listOf("Visual", "Código"), modoVisual) { modoVisual = it }
                                    BarraAcoesArquivo(
                                        mostrarQuebra = modoVisual == 1,
                                        quebrar = quebrarEfetivo,
                                        aoAlternarQuebra = if (modoVisual == 1) alternarQuebra else null,
                                        aoCopiar = if (modoVisual == 1 && arquivo.conteudo.isNotEmpty()) {
                                            {
                                                clipboard.setText(AnnotatedString(arquivo.conteudo))
                                                avisar("Código SVG copiado")
                                            }
                                        } else null,
                                        aoSalvar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.salvarNoDispositivo(contexto, arquivo)
                                                res.getOrElse { it.message ?: "Não foi possível salvar o arquivo." }
                                            }
                                        },
                                        aoCompartilhar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.compartilharArquivo(contexto, arquivo)
                                                res.exceptionOrNull()?.message
                                            }
                                        },
                                        ocupando = ocupandoAcao,
                                    )
                                    if (modoVisual == 0) {
                                        VisualizadorSvgTravado(
                                            svgConteudo = arquivo.conteudo,
                                            modifier = Modifier.weight(1f),
                                        )
                                    } else {
                                        Box(Modifier.weight(1f)) {
                                            CodigoNumerado(arquivo.conteudo, quebrarEfetivo)
                                        }
                                    }
                                }
                                TipoVisualizacaoArquivo.MARKDOWN -> {
                                    ContextTabs(listOf("Renderizado", "Código"), modoVisual) { modoVisual = it }
                                    BarraAcoesArquivo(
                                        mostrarQuebra = modoVisual == 1,
                                        quebrar = quebrarEfetivo,
                                        aoAlternarQuebra = if (modoVisual == 1) alternarQuebra else null,
                                        aoCopiar = {
                                            clipboard.setText(AnnotatedString(arquivo.conteudo))
                                            avisar("Conteúdo copiado")
                                        },
                                        aoSalvar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.salvarNoDispositivo(contexto, arquivo)
                                                res.getOrElse { it.message ?: "Não foi possível salvar o arquivo." }
                                            }
                                        },
                                        aoCompartilhar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.compartilharArquivo(contexto, arquivo)
                                                res.exceptionOrNull()?.message
                                            }
                                        },
                                        ocupando = ocupandoAcao,
                                    )
                                    if (modoVisual == 0) {
                                        Box(Modifier.weight(1f)) {
                                            LeitorMarkdown(
                                                texto = arquivo.conteudo,
                                                onAbrirArquivo = if (onAbrirArquivo != null) ::abrirLinkInterno else null,
                                            )
                                        }
                                    } else {
                                        Box(Modifier.weight(1f)) {
                                            CodigoNumerado(arquivo.conteudo, quebrarEfetivo)
                                        }
                                    }
                                }
                                TipoVisualizacaoArquivo.TEXTO_CODIGO -> {
                                    BarraAcoesArquivo(
                                        tituloSecundario = arquivo.tamanho.ifBlank { null },
                                        mostrarQuebra = true,
                                        quebrar = quebrarEfetivo,
                                        aoAlternarQuebra = alternarQuebra,
                                        aoCopiar = {
                                            clipboard.setText(AnnotatedString(arquivo.conteudo))
                                            avisar("Texto copiado")
                                        },
                                        aoSalvar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.salvarNoDispositivo(contexto, arquivo)
                                                res.getOrElse { it.message ?: "Não foi possível salvar o arquivo." }
                                            }
                                        },
                                        aoCompartilhar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.compartilharArquivo(contexto, arquivo)
                                                res.exceptionOrNull()?.message
                                            }
                                        },
                                        ocupando = ocupandoAcao,
                                    )
                                    Box(Modifier.weight(1f)) {
                                        CodigoNumerado(arquivo.conteudo, quebrarEfetivo)
                                    }
                                }
                                TipoVisualizacaoArquivo.BINARIO_EXTERNO -> {
                                    CartaoArquivoBinario(
                                        arquivo = arquivo,
                                        ocupando = ocupandoAcao,
                                        aoAbrirExterno = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.abrirArquivoExterno(contexto, arquivo)
                                                res.exceptionOrNull()?.message
                                            }
                                        },
                                        aoCompartilhar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.compartilharArquivo(contexto, arquivo)
                                                res.exceptionOrNull()?.message
                                            }
                                        },
                                        aoSalvar = {
                                            executarAcaoArquivo {
                                                val res = AcoesArquivoAndroid.salvarNoDispositivo(contexto, arquivo)
                                                res.getOrElse { it.message ?: "Não foi possível salvar o arquivo." }
                                            }
                                        },
                                        aoBaixarP0 =
                                            if (arquivo.arquivoLocalCache == null && arquivo.dadosBytes == null) {
                                                { escopo.launch { repo.baixar(arquivo.caminho) } }
                                            } else {
                                                null
                                            },
                                        modifier = Modifier.weight(1f),
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
        SnackbarHost(
            hostState = snackbar,
            modifier = Modifier.align(Alignment.BottomCenter).padding(12.dp),
        )
    }
}

@Composable
private fun BarraAcoesArquivo(
    tituloSecundario: String? = null,
    mostrarQuebra: Boolean = false,
    quebrar: Boolean = true,
    aoAlternarQuebra: (() -> Unit)? = null,
    aoCopiar: (() -> Unit)? = null,
    aoSalvar: (() -> Unit)? = null,
    aoCompartilhar: (() -> Unit)? = null,
    ocupando: Boolean = false,
) {
    Row(
        Modifier.fillMaxWidth()
            .background(cores.surfaceInset)
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 12.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        tituloSecundario?.let {
            Text(
                it,
                style = tipos.labelMedium,
                color = cores.textSecondary,
                modifier = Modifier.padding(end = 8.dp),
            )
        }
        if (mostrarQuebra && aoAlternarQuebra != null) {
            TextButton(onClick = aoAlternarQuebra, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Icon(Icons.AutoMirrored.Outlined.WrapText, null, Modifier.size(16.dp))
                Spacer(Modifier.width(4.dp))
                Text(if (quebrar) "Sem quebra" else "Quebrar linhas", style = tipos.labelMedium)
            }
        }
        if (aoCopiar != null) {
            TextButton(onClick = aoCopiar, enabled = !ocupando, contentPadding = PaddingValues(horizontal = 8.dp)) {
                Icon(Icons.Outlined.ContentCopy, null, Modifier.size(16.dp))
                Spacer(Modifier.width(4.dp))
                Text("Copiar", style = tipos.labelMedium)
            }
        }
        if (aoSalvar != null) {
            TextButton(
                onClick = aoSalvar,
                enabled = !ocupando,
                contentPadding = PaddingValues(horizontal = 8.dp),
                modifier = Modifier.testTag("btn_salvar_arquivo"),
            ) {
                Icon(Icons.Outlined.SaveAlt, null, Modifier.size(16.dp))
                Spacer(Modifier.width(4.dp))
                Text("Salvar", style = tipos.labelMedium)
            }
        }
        if (aoCompartilhar != null) {
            TextButton(
                onClick = aoCompartilhar,
                enabled = !ocupando,
                contentPadding = PaddingValues(horizontal = 8.dp),
                modifier = Modifier.testTag("btn_compartilhar_arquivo"),
            ) {
                Icon(Icons.Outlined.Share, null, Modifier.size(16.dp))
                Spacer(Modifier.width(4.dp))
                Text("Compartilhar", style = tipos.labelMedium)
            }
        }
    }
    HorizontalDivider(color = cores.outline)
}

private sealed interface EstadoDecodificacaoImagem {
    data object Carregando : EstadoDecodificacaoImagem
    data class Pronta(val bitmap: ImageBitmap) : EstadoDecodificacaoImagem
    data object FalhaDecodificacao : EstadoDecodificacaoImagem
}

@Composable
private fun VisualizadorImagemZoom(
    arquivo: EntradaPastaTrabalho,
    ocupando: Boolean,
    aoAbrirExterno: () -> Unit,
    aoSalvar: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val estadoImagem by
        produceState<EstadoDecodificacaoImagem>(EstadoDecodificacaoImagem.Carregando, arquivo) {
            value = EstadoDecodificacaoImagem.Carregando
            val decodificado =
                withContext(Dispatchers.IO) {
                    val bytes = arquivo.dadosBytes ?: arquivo.imagem?.toByteArray()
                    AcoesArquivoAndroid.decodificarBitmapSeguro(
                        arquivo = arquivo.arquivoLocalCache,
                        bytes = bytes,
                        maxLadoPx = 4096,
                    )?.asImageBitmap()
                }
            value =
                if (decodificado != null) {
                    EstadoDecodificacaoImagem.Pronta(decodificado)
                } else {
                    EstadoDecodificacaoImagem.FalhaDecodificacao
                }
        }
    var viewport by remember(arquivo) { mutableStateOf(ViewportTelaRemota()) }
    var containerSize by remember { mutableStateOf(IntSize.Zero) }
    val bmp = (estadoImagem as? EstadoDecodificacaoImagem.Pronta)?.bitmap
    Box(
        modifier
            .fillMaxSize()
            .background(cores.surfaceInset)
            .clipToBounds()
            .onSizeChanged { containerSize = it }
            .pointerInput(bmp, containerSize) {
                if (bmp == null) return@pointerInput
                detectTransformGestures { _, pan, zoom, _ ->
                    viewport =
                        GeometriaTelaRemota.aplicarTransformacao(
                            atual = viewport,
                            fatorZoom = zoom,
                            deltaPanX = pan.x,
                            deltaPanY = pan.y,
                            containerLargura = containerSize.width.toFloat(),
                            containerAltura = containerSize.height.toFloat(),
                            imagemLargura = bmp.width,
                            imagemAltura = bmp.height,
                        )
                }
            }
            .pointerInput(bmp) {
                if (bmp == null) return@pointerInput
                detectTapGestures(
                    onDoubleTap = {
                        viewport =
                            if (viewport.ampliado) ViewportTelaRemota()
                            else ViewportTelaRemota(zoom = 2.5f)
                    },
                )
            }
            .testTag("visualizador_imagem_zoom"),
        contentAlignment = Alignment.Center,
    ) {
        when (estadoImagem) {
            EstadoDecodificacaoImagem.Carregando -> {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
                    Text("Preparando imagem…", style = tipos.bodySmall, color = cores.textSecondary)
                }
            }
            EstadoDecodificacaoImagem.FalhaDecodificacao -> {
                Surface(
                    shape = formas.large,
                    color = cores.surfaceRaised,
                    border = BorderStroke(1.dp, cores.outline),
                    modifier = Modifier.padding(margem).testTag("erro_decodificacao_imagem"),
                ) {
                    Column(
                        Modifier.padding(22.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Icon(Icons.Outlined.BrokenImage, null, Modifier.size(32.dp), tint = cores.textSecondary)
                        Text("Não foi possível exibir a imagem", style = tipos.titleMedium)
                        Text(
                            "O formato pode não ser suportado neste aparelho ou o arquivo está corrompido.",
                            style = tipos.bodySmall,
                            color = cores.textSecondary,
                        )
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Button(onClick = aoAbrirExterno, enabled = !ocupando) {
                                Icon(Icons.AutoMirrored.Outlined.OpenInNew, null, Modifier.size(18.dp))
                                Spacer(Modifier.width(6.dp))
                                Text("Abrir com outro app")
                            }
                            OutlinedButton(onClick = aoSalvar, enabled = !ocupando) {
                                Icon(Icons.Outlined.SaveAlt, null, Modifier.size(18.dp))
                                Spacer(Modifier.width(6.dp))
                                Text("Salvar")
                            }
                        }
                    }
                }
            }
            is EstadoDecodificacaoImagem.Pronta -> {
                Image(
                    bitmap = bmp!!,
                    contentDescription = arquivo.caminho.substringAfterLast('/'),
                    contentScale = ContentScale.Fit,
                    modifier =
                        Modifier.fillMaxSize().graphicsLayer {
                            scaleX = viewport.zoom
                            scaleY = viewport.zoom
                            translationX = viewport.panX
                            translationY = viewport.panY
                        },
                )
                if (viewport.ampliado) {
                    Surface(
                        onClick = { viewport = ViewportTelaRemota() },
                        modifier = Modifier.align(Alignment.BottomEnd).padding(14.dp),
                        shape = CircleShape,
                        color = cores.surfaceRaised.copy(alpha = 0.92f),
                        border = BorderStroke(1.dp, cores.outline),
                    ) {
                        Text(
                            "${"%.1f".format(viewport.zoom)}× · Resetar",
                            Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                            style = tipos.labelMedium,
                            color = cores.textPrimary,
                        )
                    }
                }
            }
        }
    }
}

@SuppressLint("SetJavaScriptEnabled")
@Composable
private fun VisualizadorSvgTravado(
    svgConteudo: String,
    modifier: Modifier = Modifier,
) {
    val fundoHex = colorParaHex(cores.surface)
    val textoHex = colorParaHex(cores.textPrimary)
    val html =
        remember(svgConteudo, fundoHex, textoHex) {
            AcoesArquivoAndroid.montarHtmlSvgSeguro(svgConteudo, fundoHex, textoHex)
        }
    AndroidView(
        modifier = modifier.fillMaxSize().background(cores.surface).testTag("visualizador_svg"),
        factory = { ctx ->
            WebView(ctx).apply {
                webViewClient =
                    object : WebViewClient() {
                        override fun shouldOverrideUrlLoading(
                            view: WebView?,
                            request: WebResourceRequest?,
                        ): Boolean = true

                        @Deprecated("Deprecated in Java")
                        override fun shouldOverrideUrlLoading(view: WebView?, url: String?): Boolean = true
                    }
                settings.apply {
                    javaScriptEnabled = false
                    allowFileAccess = false
                    allowContentAccess = false
                    blockNetworkLoads = true
                    @Suppress("DEPRECATION")
                    allowFileAccessFromFileURLs = false
                    @Suppress("DEPRECATION")
                    allowUniversalAccessFromFileURLs = false
                    builtInZoomControls = true
                    displayZoomControls = false
                    loadWithOverviewMode = true
                    useWideViewPort = true
                }
                setBackgroundColor(android.graphics.Color.TRANSPARENT)
                loadDataWithBaseURL(null, html, "text/html", "UTF-8", null)
            }
        },
        update = { webView ->
            if (webView.tag != html) {
                webView.tag = html
                webView.loadDataWithBaseURL(null, html, "text/html", "UTF-8", null)
            }
        },
        onRelease = { webView ->
            webView.destroy()
        },
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CartaoArquivoBinario(
    arquivo: EntradaPastaTrabalho,
    ocupando: Boolean,
    aoAbrirExterno: () -> Unit,
    aoCompartilhar: () -> Unit,
    aoSalvar: () -> Unit,
    aoBaixarP0: (() -> Unit)?,
    modifier: Modifier = Modifier,
) {
    val nome = arquivo.caminho.substringBefore('#').substringAfterLast('/').ifBlank { arquivo.caminho }
    val mime = TipoArquivoMidia.mimeResolvido(arquivo.mime, arquivo.caminho)
    val ehPdf = mime == "application/pdf" || nome.endsWith(".pdf", ignoreCase = true)
    val tamanho =
        arquivo.tamanho.ifBlank {
            arquivo.tamanhoBytes?.let { formatarTamanhoAnexo(it) }.orEmpty()
        }
    val prontoNoCache = arquivo.arquivoLocalCache?.exists() == true || arquivo.dadosBytes != null
    Box(modifier.fillMaxSize().padding(margem), contentAlignment = Alignment.Center) {
        Surface(
            shape = formas.large,
            color = cores.surfaceRaised,
            border = BorderStroke(1.dp, cores.outline),
            modifier = Modifier.fillMaxWidth().testTag("cartao_arquivo_binario"),
        ) {
            Column(
                Modifier.padding(22.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Box(
                    Modifier.size(56.dp).clip(CircleShape).background(cores.surfaceInset),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        if (ehPdf) Icons.Outlined.PictureAsPdf else Icons.AutoMirrored.Outlined.InsertDriveFile,
                        null,
                        Modifier.size(28.dp),
                        tint = cores.link,
                    )
                }
                Text(
                    nome,
                    style = tipos.titleMedium,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                val meta = listOfNotNull(tamanho.ifBlank { null }, mime.takeIf { it != "application/octet-stream" }).joinToString(" · ")
                if (meta.isNotEmpty()) {
                    Text(meta, style = tipos.labelMedium, color = cores.textSecondary)
                }
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    if (prontoNoCache) {
                        Button(onClick = aoAbrirExterno, enabled = !ocupando) {
                            Icon(Icons.AutoMirrored.Outlined.OpenInNew, null, Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Abrir com outro app")
                        }
                        FilledTonalButton(onClick = aoCompartilhar, enabled = !ocupando) {
                            Icon(Icons.Outlined.Share, null, Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Compartilhar")
                        }
                        OutlinedButton(onClick = aoSalvar, enabled = !ocupando) {
                            Icon(Icons.Outlined.SaveAlt, null, Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Salvar")
                        }
                    } else if (aoBaixarP0 != null) {
                        Button(onClick = aoBaixarP0, enabled = !ocupando) {
                            Icon(Icons.Outlined.Download, null, Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Baixar arquivo")
                        }
                    } else {
                        Text(
                            "Conteúdo binário indisponível neste dispositivo.",
                            style = tipos.bodySmall,
                            color = cores.textSecondary,
                        )
                    }
                }
            }
        }
    }
}

private fun colorParaHex(cor: Color): String {
    val rgb = cor.toArgb() and 0xFFFFFF
    return "#%06X".format(rgb)
}
