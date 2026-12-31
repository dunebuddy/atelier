package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.outlined.ArrowDownward
import kotlinx.coroutines.launch
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.scrollBy
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material3.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.arquivos.AcoesArquivoAndroid
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@Composable
fun ConversaTab(
    sessao: Sessao,
    conversa: ConversaResumo,
    atencao: () -> Unit,
    abrir: (PedidoArquivo) -> Unit,
) {
    val repo = sessao.repo
    val leitura by repo.somenteLeitura.collectAsState()
    val suportaArquivoMidia by repo.suportaArquivoMidia.collectAsState()
    val cacheMiniaturas = remember(conversa.id) { linkedMapOf<String, ImageBitmap>() }
    val abrirPasta: (String) -> Unit = { caminho ->
        abrir(PedidoArquivo(caminho = caminho, origem = ORIGEM_PASTA_TRABALHO))
    }
    val abrirLinkArquivo: (String) -> Unit = { destino ->
        val limpo = destino.substringBefore('#').substringBefore('?')
        val nome = limpo.substringAfterLast('/').ifBlank { destino }
        val origem =
            if (!suportaArquivoMidia && RpcCompanionRepository.caminhoRelativoSeguro(limpo)) {
                ORIGEM_PASTA_TRABALHO
            } else {
                ORIGEM_CITADO_NA_CONVERSA
            }
        abrir(
            PedidoArquivo(
                caminho = if (origem == ORIGEM_PASTA_TRABALHO) limpo else nome,
                origem = origem,
                caminhoCitado = if (origem == ORIGEM_CITADO_NA_CONVERSA) destino else null,
                titulo = nome,
            )
        )
    }
    val abrirAnexo: (AnexoMensagem) -> Unit = { anexo ->
        val caminhoAnexo = anexo.caminho?.takeIf { it.isNotBlank() }
        val pedido =
            when {
                caminhoAnexo != null && TipoArquivoMidia.ehCaminhoAbsolutoOuUrlArquivo(caminhoAnexo) ->
                    PedidoArquivo(
                        caminho = anexo.nome,
                        origem = ORIGEM_CITADO_NA_CONVERSA,
                        caminhoCitado = caminhoAnexo,
                        titulo = anexo.nome,
                    )
                caminhoAnexo != null ->
                    PedidoArquivo(
                        caminho = caminhoAnexo,
                        origem = ORIGEM_ANEXOS_CONVERSA,
                        titulo = anexo.nome,
                    )
                else ->
                    PedidoArquivo(
                        caminho = "anexos/${anexo.nome}",
                        origem = ORIGEM_ANEXOS_CONVERSA,
                        titulo = anexo.nome,
                    )
            }
        abrir(pedido)
    }
    val carregarMiniatura: (suspend (String) -> ImageBitmap?)? =
        remember(conversa.id, repo, suportaArquivoMidia) {
            if (!suportaArquivoMidia) {
                null
            } else {
                { destino ->
                    if (!TipoArquivoMidia.ehImagemRaster(null, destino)) {
                        null
                    } else {
                        cacheMiniaturas[destino]
                            ?: run {
                                val nome = destino.substringBefore('#').substringBefore('?').substringAfterLast('/').ifBlank { destino }
                                val arq =
                                    repo.abrirArquivo(
                                        caminho = nome,
                                        origem = ORIGEM_CITADO_NA_CONVERSA,
                                        caminhoCitado = destino,
                                        permitirFallbackP0 = false,
                                    )
                                val bmp =
                                    if (arq != null) {
                                        withContext(Dispatchers.IO) {
                                            val bytes = arq.dadosBytes ?: arq.imagem?.toByteArray()
                                            AcoesArquivoAndroid.decodificarBitmapSeguro(
                                                arquivo = arq.arquivoLocalCache,
                                                bytes = bytes,
                                                maxLadoPx = 768,
                                            )?.asImageBitmap()
                                        }
                                    } else {
                                        null
                                    }
                                if (bmp != null) {
                                    if (cacheMiniaturas.size >= 16) {
                                        cacheMiniaturas.remove(cacheMiniaturas.keys.first())
                                    }
                                    cacheMiniaturas[destino] = bmp
                                }
                                bmp
                            }
                    }
                }
            }
        }
    val capacidades = if (leitura) conversa.capacidades.copy(
        enviar = false, responder = false, parar = false, permissao = false,
    ) else conversa.capacidades
    val modo by sessao.modo.collectAsState()
    val eventos by repo.eventos.collectAsState()
    val pergunta by repo.pergunta.collectAsState()
    val permissao by repo.permissao.collectAsState()
    val alterados by repo.alterados.collectAsState()
    val turno by repo.emResposta.collectAsState()
    val plano by repo.plano.collectAsState()
    val fila by repo.fila.collectAsState()
    val helloConfirmado by repo.helloConfirmado.collectAsState()
    val suportaAnexos by repo.suportaUploadAnexo.collectAsState()
    val progressoUpload by repo.progressoUploadAnexo.collectAsState()
    val workspace by repo.workspaceAtivo.collectAsState()
    val rascunhos by sessao.rascunhosAnexos.collectAsState()
    val chaveAnexos = workspace to conversa.id
    val rascunhoAnexos = rascunhos[chaveAnexos] ?: RascunhoAnexosConversa()
    val progressoConversa = progressoUpload?.takeIf { it.conversa == conversa.id }
    val estadoAnexos = EstadoEnvioAnexos.daSessao(helloConfirmado, suportaAnexos)
    val podeAnexar = estadoAnexos.permiteAnexar && capacidades.enviar
    val vagasAnexos = MAX_ANEXOS_MENSAGEM - rascunhoAnexos.anexos.size
    val preparandoOuEnviando = rascunhoAnexos.preparando || rascunhoAnexos.enviando || progressoConversa != null
    val envioBloqueado = preparandoOuEnviando ||
        (rascunhoAnexos.anexos.isNotEmpty() && !estadoAnexos.permiteEnviar)
    var rascunhoEditar by rememberSaveable(chaveAnexos) { mutableStateOf<String?>(null) }
    var idEditando by rememberSaveable(chaveAnexos) { mutableStateOf<Long?>(null) }
    val pensando = turno == conversa.id
    val temMais by repo.temMaisAnteriores.collectAsState()
    val carregandoAnteriores by repo.carregandoAnteriores.collectAsState()
    val erroAnteriores by repo.erroAnteriores.collectAsState()
    val lista = rememberLazyListState()
    // ids únicos: a LazyColumn usa a chave para não recompor centenas de mensagens a cada delta
    val historico = remember(eventos, conversa.id) {
        eventos.filter { it.conversa == conversa.id }.distinctBy { it.evento }
    }
    val temPermissao = conversa.id == permissao.conversa
    // pergunta aberta vinda do fio da conversa (sem cartão de permissão por perto)
    val temPergunta =
        conversa.id == pergunta.conversa &&
            pergunta.titulo.isNotEmpty() &&
            pergunta.resposta == null
    val temCartoes = temPermissao || temPergunta
    // o rodapé "pensando…" fica DENTRO do card da resposta em andamento (último item do agente);
    // só vira card próprio quando o turno começou e nenhum bloco do agente chegou ainda
    val continuaNoUltimoCard = pensando && historico.lastOrNull()?.dePaulo == false
    val rodapePensando: @Composable () -> Unit = {
        RodapePensando(
            conversa.agente,
            plano.firstOrNull { it.atual && !it.concluido }?.titulo,
            capacidades.parar,
        ) { sessao.executar { pararTurno(conversa.id) } }
    }
    val ancora = if (temPermissao) permissao.evento else pergunta.evento
    val inicio = if (temCartoes) historico.takeWhile { it.evento < ancora } else emptyList()
    val cartoes = (if (temPermissao) 1 else 0) + (if (temPergunta) 1 else 0)
    // item fixo no topo (indicador / botão de mensagens anteriores) desloca todos os índices
    val topo = if (temMais || carregandoAnteriores) 1 else 0
    // Regra de ouro do chat: no fim (ao abrir, ao enviar, ou rolando até o rodapé) a tela fica
    // colada no rodapé; fora do fim, NENHUM movimento automático.
    var seguirFim by remember(conversa.id) { mutableStateOf(true) }
    val escopo = rememberCoroutineScope()
    val rolandoAuto = remember(conversa.id) { BooleanArray(1) }
    suspend fun irAoFim() {
        val total = lista.layoutInfo.totalItemsCount
        if (total <= 0) return
        rolandoAuto[0] = true
        try {
            lista.scrollToItem(total - 1)
            // o último card pode ser maior que a tela: encosta no rodapé absoluto
            lista.scrollBy(1_000_000f)
        } finally {
            rolandoAuto[0] = false
        }
    }
    // Ao abrir a conversa (e quando o histórico inicial chega) vai para o fim: as mensagens
    // recentes, não o evento 0 de dias atrás. Uma vez por conversa.
    var rolouAoAbrir by remember(conversa.id) { mutableStateOf(false) }
    LaunchedEffect(conversa.id, historico.isNotEmpty()) {
        if (!rolouAoAbrir && historico.isNotEmpty()) {
            irAoFim()
            // só depois do scroll inicial: o lazy load nunca dispara antes de chegar ao fim
            rolouAoAbrir = true
        }
    }
    // Lazy load: ao rolar até o topo pede a página anterior (uma de cada vez).
    LaunchedEffect(conversa.id) {
        snapshotFlow {
            rolouAoAbrir && temMais && !carregandoAnteriores && !erroAnteriores &&
                !seguirFim && lista.firstVisibleItemIndex == 0 &&
                lista.firstVisibleItemScrollOffset < 40 && lista.canScrollForward
        }.collect { pronto ->
            if (pronto) sessao.executar { carregarAnteriores(conversa.id) }
        }
    }
    // Preservar a leitura: guarda a mensagem do topo da tela e, quando chegam itens mais antigos,
    // volta a ela (a LazyColumn só segura a posição se o primeiro item visível for uma mensagem).
    val anchor = remember(conversa.id) { AncoraLeitura() }
    LaunchedEffect(conversa.id) {
        snapshotFlow { lista.firstVisibleItemIndex to lista.firstVisibleItemScrollOffset }
            .collect { (indice, offset) ->
                if (anchor.congelada) return@collect
                val visivel =
                    lista.layoutInfo.visibleItemsInfo.firstOrNull {
                        (it.key as? String)?.startsWith("m") == true
                    } ?: return@collect
                anchor.evento = (visivel.key as String).drop(1).toLongOrNull()
                anchor.offset = (-visivel.offset).coerceAtLeast(0)
            }
    }
    val primeiroEvento = historico.firstOrNull()?.evento
    LaunchedEffect(primeiroEvento) {
        val anterior = anchor.primeiroEvento
        anchor.primeiroEvento = primeiroEvento
        val ancorado = anchor.evento
        if (rolouAoAbrir && anterior != null && primeiroEvento != null && primeiroEvento < anterior && ancorado != null) {
            val pos = historico.indexOfFirst { it.evento == ancorado }
            if (pos >= 0) {
                val base = if (temMais || carregandoAnteriores) 1 else 0
                lista.scrollToItem(base + pos + if (pos >= inicio.size) cartoes else 0, anchor.offset)
            }
        }
    }
    LaunchedEffect(carregandoAnteriores) {
        if (carregandoAnteriores) {
            anchor.congelada = true
        } else {
            // dá tempo de a página chegar à lista antes de voltar a seguir a rolagem
            withFrameNanos {}
            withFrameNanos {}
            anchor.congelada = false
        }
    }
    // arrastar para fora do fim solta o rodapé; encostar de novo nele volta a segui-lo
    LaunchedEffect(conversa.id) {
        snapshotFlow { Triple(lista.isScrollInProgress, lista.canScrollForward, rolandoAuto[0]) }
            .collect { (arrastando, podeDescer, auto) ->
                if (auto) return@collect
                if (arrastando && podeDescer) seguirFim = false
                else if (!podeDescer) seguirFim = true
            }
    }
    // A animação do teclado muda a altura disponível sem mudar a última mensagem.
    LaunchedEffect(lista) {
        var altura = 0
        snapshotFlow { lista.layoutInfo.viewportSize.height }.collect { nova ->
            if (nova in 1 until altura && seguirFim && !lista.isScrollInProgress) irAoFim()
            altura = nova
        }
    }
    LaunchedEffect(historico.lastOrNull()) {
        if (seguirFim && rolouAoAbrir && historico.isNotEmpty() && !lista.isScrollInProgress) irAoFim()
    }
    // O card "pensando…" é o último item: só rola até ele se o leitor está no fim.
    LaunchedEffect(pensando) {
        if (pensando && seguirFim && rolouAoAbrir && !lista.isScrollInProgress) irAoFim()
    }
    Column(Modifier.fillMaxSize().testTag("aba_conteudo_conversa")) {
        Box(Modifier.weight(1f).fillMaxWidth()) {
        LazyColumn(
            Modifier.fillMaxSize().testTag("lista_conversa"),
            state = lista,
            contentPadding = PaddingValues(margem, 24.dp),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            if (temMais || carregandoAnteriores) {
                item(key = "topo_anteriores") {
                    Box(Modifier.fillMaxWidth().testTag("topo_anteriores"), contentAlignment = Alignment.Center) {
                        if (carregandoAnteriores) {
                            CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                        } else {
                            TextButton(onClick = { sessao.executar { carregarAnteriores(conversa.id) } }) {
                                Text(if (erroAnteriores) "Tentar carregar anteriores" else "Carregar mensagens anteriores")
                            }
                        }
                    }
                }
            }
            items(inicio, key = { "m${it.evento}" }) {
                Mensagem(
                    it,
                    alterados,
                    abrirPasta,
                    conversa.agente,
                    rodapePensando = if (continuaNoUltimoCard && it.evento == historico.last().evento) rodapePensando else null,
                    abrirLinkArquivo = abrirLinkArquivo,
                    abrirAnexo = abrirAnexo,
                    carregarMiniatura = carregarMiniatura,
                )
            }
            if (temCartoes) {
                if (temPermissao) {
                    item(key = "cartao_permissao") {
                        PermissionCard(
                            permissao,
                            capacidades.permissao,
                            { assinatura -> sessao.executar { aprovarPermissao(permissao, assinatura) } },
                            { sessao.executar { recusarPermissao(permissao) } },
                            previa = modo == Sessao.Modo.PREVIA,
                        )
                    }
                }
                if (temPergunta) item(key = "cartao_pergunta") {
                    QuestionCard(pergunta, capacidades) {
                        sessao.executar { responderPergunta(pergunta, it) }
                    }
                }
            }
            items(historico.drop(inicio.size), key = { "m${it.evento}" }) {
                Mensagem(
                    it,
                    alterados,
                    abrirPasta,
                    conversa.agente,
                    rodapePensando = if (continuaNoUltimoCard && it.evento == historico.last().evento) rodapePensando else null,
                    abrirLinkArquivo = abrirLinkArquivo,
                    abrirAnexo = abrirAnexo,
                    carregarMiniatura = carregarMiniatura,
                )
            }
            if (pensando && !continuaNoUltimoCard) {
                item(key = "agente_pensando") {
                    AgentePensando(
                        conversa.agente,
                        plano.firstOrNull { it.atual && !it.concluido }?.titulo,
                        capacidades.parar,
                    ) { sessao.executar { pararTurno(conversa.id) } }
                }
            }
        }
        if (rolouAoAbrir && lista.canScrollForward) {
            Surface(
                onClick = {
                    seguirFim = true
                    escopo.launch { irAoFim() }
                },
                modifier =
                    Modifier.align(Alignment.BottomCenter)
                        .padding(bottom = 12.dp)
                        .size(40.dp)
                        .testTag("btn_ir_para_o_final"),
                shape = CircleShape,
                color = cores.surfaceRaised,
                border = BorderStroke(1.dp, cores.outlineStrong),
                shadowElevation = 3.dp,
            ) {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Icon(
                        Icons.Outlined.ArrowDownward,
                        "Ir para o final",
                        Modifier.size(20.dp),
                        tint = cores.textPrimary,
                    )
                }
            }
        }
        }
        if (fila.isNotEmpty()) {
            FaixaFila(
                fila.map { item ->
                    when {
                        item.erro == AVISO_ANEXOS_INCOMPATIVEIS ->
                            item.copy(erro = estadoAnexos.aviso)
                        item.erro == AVISO_RECONEXAO && helloConfirmado ->
                            item.copy(
                                erro = if (item.anexos.isNotEmpty() && !estadoAnexos.permiteEnviar) {
                                    estadoAnexos.aviso
                                } else {
                                    "Conexão restabelecida. Toque em Reenviar."
                                },
                            )
                        else -> item
                    }
                },
                habilitada = !leitura && progressoConversa == null,
                podeReenviarAnexos = estadoAnexos.permiteEnviar,
                reenviar = { item -> sessao.executar { reenviarItemFalho(conversa.id, item.id) } },
                editar = { item ->
                    rascunhoEditar = item.texto
                    idEditando = item.id
                },
                cancelar = { item -> sessao.executar { tirarDaFila(conversa.id, item.id) } },
            )
        }
        BandejaAnexos(
            rascunhoAnexos,
            estadoAnexos.aviso,
            progressoConversa,
            remover = { sessao.removerAnexo(chaveAnexos, it) },
            cancelar = { repo.cancelarUploadAnexos(conversa.id) },
        )
        VoiceComposer(
            capacidades,
            ferramentas = { BotaoFerramentas(sessao, conversa, atencao, abrirPasta) },
            anexar = {
                key(chaveAnexos) {
                    MenuAnexos(sessao, chaveAnexos, podeAnexar, !preparandoOuEnviando, vagasAnexos)
                }
            },
            temAnexos = rascunhoAnexos.anexos.isNotEmpty() && podeAnexar,
            envioBloqueado = envioBloqueado,
            repo = repo,
            enviar = {
                seguirFim = true
                sessao.enviarMensagemCompositor(chaveAnexos, it)
            },
            rascunhoExterno = rascunhoEditar ?: rascunhoAnexos.legendaCancelada,
            aoConsumirRascunho = {
                if (rascunhoEditar != null) {
                    val id = idEditando
                    rascunhoEditar = null
                    idEditando = null
                    if (id != null) sessao.executar {
                        if (this === repo && workspaceAtivo.value == chaveAnexos.first) tirarDaFila(conversa.id, id)
                    }
                } else sessao.consumirLegendaCancelada(chaveAnexos)
            },
        )
    }
}

/** "Na fila": mensagens aguardando a vez, em envio ou que falharam, acima do compositor. */
@Composable
private fun FaixaFila(
    fila: List<ItemFila>,
    habilitada: Boolean,
    podeReenviarAnexos: Boolean,
    reenviar: (ItemFila) -> Unit,
    editar: (ItemFila) -> Unit,
    cancelar: (ItemFila) -> Unit,
) {
    val temFalha = fila.any { it.falhou }
    val soFalhas = fila.all { it.falhou }
    Column(
        Modifier.fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp)
            .heightIn(max = 180.dp)
            .background(
                if (temFalha) cores.erro.copy(alpha = 0.08f) else cores.surfaceInset,
                formas.medium,
            )
            .border(
                1.dp,
                if (temFalha) cores.sobreErro.copy(alpha = 0.45f) else cores.outline,
                formas.medium,
            )
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 12.dp, vertical = 8.dp)
            .testTag("faixa_fila"),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(
                if (temFalha) Icons.Outlined.ErrorOutline else Icons.Outlined.Schedule,
                null,
                Modifier.size(14.dp),
                tint = if (temFalha) cores.sobreErro else cores.textSecondary,
            )
            Spacer(Modifier.width(6.dp))
            Text(
                when {
                    soFalhas && fila.size > 1 -> "Não enviadas (${fila.size})"
                    soFalhas -> "Não enviada"
                    fila.size > 1 -> "Na fila (${fila.size})"
                    else -> "Na fila"
                },
                style = tipos.labelMedium,
                color = if (temFalha) cores.sobreErro else cores.textSecondary,
            )
        }
        fila.forEach { item ->
            Row(
                Modifier.fillMaxWidth().padding(top = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(Modifier.weight(1f)) {
                    Text(
                        item.texto.ifBlank { item.anexosResumo.joinToString(", ") { it.nome } },
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                        style = tipos.bodyMedium,
                        color = cores.textPrimary,
                    )
                    when {
                        item.falhou ->
                            Text(
                                item.erro?.takeIf { it.isNotBlank() } ?: "Falha ao enviar",
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                                style = tipos.labelSmall,
                                color = cores.sobreErro,
                            )
                        item.pendente ->
                            Text(
                                "Enviando…",
                                style = tipos.labelSmall,
                                color = cores.textSecondary,
                            )
                    }
                }
                if (item.falhou) {
                    IconButton(
                        { reenviar(item) },
                        Modifier.size(36.dp).testTag("fila_reenviar_${item.id}"),
                        enabled = habilitada && (item.anexos.isEmpty() || podeReenviarAnexos),
                    ) {
                        Icon(
                            Icons.Outlined.Refresh,
                            "Reenviar mensagem",
                            Modifier.size(18.dp),
                            tint = cores.link,
                        )
                    }
                }
                if (item.anexosResumo.isEmpty()) {
                    IconButton(
                        { editar(item) },
                        Modifier.size(36.dp).testTag("fila_editar_${item.id}"),
                        enabled = habilitada && !item.pendente,
                    ) {
                        Icon(Icons.Outlined.Edit, "Editar mensagem da fila", Modifier.size(18.dp))
                    }
                }
                IconButton(
                    { cancelar(item) },
                    Modifier.size(36.dp).testTag("fila_cancelar_${item.id}"),
                    enabled = habilitada,
                ) {
                    Icon(
                        Icons.Outlined.Close,
                        if (item.falhou) "Descartar mensagem" else "Cancelar mensagem da fila",
                        Modifier.size(18.dp),
                    )
                }
            }
        }
    }
}

/** Mensagem do topo da tela antes de entrarem itens mais antigos (preserva a posição de leitura). */
private class AncoraLeitura {
    var evento: Long? = null
    var offset: Int = 0
    var primeiroEvento: Long? = null
    @Volatile var congelada: Boolean = false
}
