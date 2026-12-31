package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.data.suportaMesas
import br.com.atelier.companion.data.wire.RpcCompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*
import androidx.activity.compose.BackHandler
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import br.com.atelier.companion.platform.notifications.TipoAlerta
import kotlinx.coroutines.launch

@Composable
fun ConversaHostScreen(sessao: Sessao, estado: EstadoConexao) {
    val workspace by sessao.repo.workspaceAtivo.collectAsState()
    key(workspace, estado.mandatario.deviceId) { NavegacaoCompanion(sessao, estado, workspace) }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun NavegacaoCompanion(sessao: Sessao, estado: EstadoConexao, workspace: String?) {
    val repo = sessao.repo
    val ids by repo.workspacesAutorizados.collectAsState()
    val detalhes by repo.escoposDetalhe.collectAsState()
    val nome = rotuloWorkspace(workspace, ids, detalhes)
    val pc = estado.mandatario
    val mesas by repo.mesas.collectAsState()
    val ativa by repo.mesaAtiva.collectAsState()
    val mesa = mesas.find { it.chave == ativa } ?: mesas.firstOrNull()
    val pendencias by repo.pendencias.collectAsState()
    val conversas by repo.conversas.collectAsState()
    val somenteLeitura by repo.somenteLeitura.collectAsState()
    val capacidades by repo.capacidades.collectAsState()
    val suportaArquivoMidia by repo.suportaArquivoMidia.collectAsState()
    val erroRecente by repo.erroRecente.collectAsState()
    val gaveta = rememberDrawerState(DrawerValue.Closed)
    val escopo = rememberCoroutineScope()
    val estados = rememberSaveableStateHolder()
    val paginasDocumentos = remember { PaginacaoCatalogo<CatalogoDocumentos>() }
    val paginasConversas = remember { PaginacaoCatalogo<PaginaConversas>() }
    var selecoes by rememberSaveable { mutableStateOf(mapOf<String, String>()) }
    val aba = mesa?.selecionarAba(selecoes[mesa.chave])
    var destino by rememberSaveable { mutableStateOf(Destino.BANCADA) }
    var canal by rememberSaveable { mutableStateOf("") }
    var documento by remember { mutableStateOf<DocumentoResumo?>(null) }
    var historico by remember { mutableStateOf<ConversaResumo?>(null) }
    var pilhaArquivos by remember { mutableStateOf<List<PedidoArquivo>>(emptyList()) }
    var recarregarAbaArquivo by remember { mutableIntStateOf(0) }
    var preferencias by rememberSaveable { mutableStateOf(false) }
    var atencao by rememberSaveable { mutableStateOf(false) }
    var adicionar by rememberSaveable { mutableStateOf(false) }
    var telaId by rememberSaveable { mutableStateOf<String?>(null) }
    var telaNome by rememberSaveable { mutableStateOf<String?>(null) }
    var atualizar by remember { mutableIntStateOf(0) }
    val leitor = documento != null || historico != null
    val doc = documento
    val chat = historico
    val ref = aba?.referencia

    fun fecharGaveta() { escopo.launch { gaveta.close() } }
    fun navegar(alvo: Destino) {
        destino = alvo
        documento = null
        historico = null
        canal = ""
        adicionar = false
        fecharGaveta()
    }
    fun irParaMesa(chave: String, alvo: AbaMesa? = null) {
        if (alvo != null) selecoes = selecoes + (chave to alvo.identidade)
        escopo.launch { repo.selecionarMesa(chave) }
        navegar(Destino.BANCADA)
    }
    fun novoTerminal(chave: String) {
        adicionar = false
        escopo.launch {
            repo.abrirTerminal(chave)
            val id = repo.terminalAtivo.value ?: return@launch
            val terminal = repo.mesas.value.find { it.chave == chave }?.abas?.find {
                it.tipo.equals("terminal", true) && it.terminalId == id
            }
            if (terminal != null) selecoes = selecoes + (chave to terminal.identidade)
        }
    }
    fun voltar() {
        when {
            leitor -> { documento = null; historico = null }
            canal.isNotEmpty() -> canal = ""
            else -> navegar(Destino.BANCADA)
        }
    }
    fun verTela(id: String?, titulo: String) {
        telaId = id
        telaNome = titulo
        fecharGaveta()
    }
    fun verPc() = verTela(pc.deviceId.ifBlank { null }, pc.nome)
    fun abrirPedidoArquivo(pedido: PedidoArquivo) {
        pilhaArquivos = pilhaArquivos + pedido
    }
    fun abrirLinkDocumento(documentoCodigo: String, destino: String) {
        val limpo = destino.substringBefore('#').substringBefore('?')
        val nome = limpo.substringAfterLast('/').substringAfterLast('\\').ifBlank { destino }
        abrirPedidoArquivo(
            PedidoArquivo(
                caminho = nome,
                origem = ORIGEM_CITADO_NO_DOCUMENTO,
                caminhoCitado = destino,
                documentoCodigo = documentoCodigo,
                titulo = nome,
            )
        )
    }
    fun swarm(id: String) {
        atencao = false
        telaNome = null
        pilhaArquivos = emptyList()
        navegar(Destino.SWARM)
        canal = id
    }
    fun abrirChat(c: ConversaResumo) {
        val origem = mesas.mesaDaConversa(c)
        if (origem != null && c.aoVivo && c.emAba != false) irParaMesa(origem.chave, origem.abaDaConversa(c.id))
        else historico = c
    }
    fun recarregar() {
        atualizar++
        sessao.executar {
            when (destino) {
                Destino.SWARM -> atualizarSwarm()
                Destino.BANCADA -> { atualizarMesas(); recarregarConversas() }
                Destino.CONVERSAS -> atualizarMesas()
                Destino.DOCUMENTOS -> Unit
            }
        }
    }
    val notificacao by sessao.destino.collectAsState()
    LaunchedEffect(notificacao) {
        val sinal = notificacao ?: return@LaunchedEffect
        when (sinal.tipo) {
            TipoAlerta.AJUDA_SWARM -> sinal.canalUuid?.let(::swarm)
            TipoAlerta.PERGUNTA, TipoAlerta.PERMISSAO -> atencao = true
            TipoAlerta.SEGURANCA_REDE -> preferencias = true
        }
        sessao.consumirDestino()
    }
    LaunchedEffect(gaveta.isOpen) {
        if (gaveta.isOpen && workspace != null) {
            launch { repo.atualizarMesas() }
            repo.atualizarSwarm()
        }
    }
    BackHandler(gaveta.isClosed && destino != Destino.BANCADA) { voltar() }
    val titulo = doc?.titulo ?: chat?.titulo ?: if (destino == Destino.BANCADA) mesa?.titulo ?: "Geral" else destino.titulo
    val acoes = buildList<Pair<String, () -> Unit>> {
        when {
            doc != null -> add("Atualizar documento" to { sessao.executar { carregarDocumento(doc.codigo) } })
            chat != null -> add("Voltar às conversas" to ::voltar)
            destino == Destino.BANCADA -> {
                if (aba?.tipo.equals("terminal", true) && ref != null && !somenteLeitura)
                    add("Fechar terminal" to { sessao.executar { fecharTerminal(ref) } })
                if (aba?.tipo.equals("documento", true) && ref != null)
                    add("Atualizar documento" to { sessao.executar { carregarDocumento(ref) } })
                if (aba?.tipo.equals("arquivo", true))
                    add("Atualizar arquivo" to { recarregarAbaArquivo++ })
                if (mesa != null) add("Abrir na bancada" to { adicionar = true })
                add("Atualizar bancadas" to ::recarregar)
            }
            else -> add("Atualizar ${destino.titulo}" to ::recarregar)
        }
        add("Ver tela do ${pc.nome}" to ::verPc)
    }
    ModalNavigationDrawer(
        drawerState = gaveta, gesturesEnabled = gaveta.isOpen,
        drawerContent = {
            ModalDrawerSheet(drawerContainerColor = cores.frame, windowInsets = WindowInsets(0)) {
                GavetaContexto(repo, estado, destino, ::navegar, { irParaMesa(it) },
                    trocarWorkspace = { fecharGaveta(); sessao.executar { selecionarWorkspace(it) } },
                    conectar = { fecharGaveta(); sessao.executar { conectarNoPc(it) } },
                    aoVerTela = ::verPc, preferencias = { fecharGaveta(); preferencias = true })
            }
        },
    ) {
        Column(Modifier.fillMaxSize().imePadding().testTag("tela_conversa_host")) {
            val seta = leitor || canal.isNotEmpty()
            AtelierTopBar(titulo, nome, "Rede Pessoal", !estado.reconectando, pendencias.size, seta,
                { if (seta) voltar() else escopo.launch { gaveta.open() } }, { atencao = true }, acoes)
            if (estado.reconectando || erroRecente != null) {
                BannerStatusConexao(
                    reconectando = estado.reconectando,
                    erro = erroRecente,
                    aoReconectar = { sessao.reconectarReal() },
                    aoDispensar = { repo.dispensarErroRecente() },
                )
            }
            if (destino == Destino.BANCADA && mesa != null) {
                FaixaAbas(mesa, aba, { selecoes = selecoes + (mesa.chave to it.identidade) }) { adicionar = true }
            }
            if (destino == Destino.BANCADA && mesa != null) AvisoFoto(mesa)
            Box(Modifier.weight(1f)) {
                when {
                    ids.isEmpty() -> Text("Conectado à Rede Pessoal. Aguardando a liberação de um Workspace.",
                        Modifier.align(Alignment.Center).padding(margem).testTag("aguardando_workspaces"))
                    doc != null -> Column {
                        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = margem)) {
                            TextButton(enabled = mesa != null, onClick = {
                                if (mesa != null) escopo.launch {
                                    repo.abrirDocumentoComoAba(mesa.chave, doc)
                                    val alvo = repo.mesas.value.find { it.chave == mesa.chave }?.abas?.find {
                                        it.tipo.equals("documento", true) && it.referencia == doc.codigo
                                    }
                                    irParaMesa(mesa.chave, alvo)
                                }
                            }) { Text("Abrir como aba") }
                            doc.mesaChave?.let { chave ->
                                TextButton({ irParaMesa(chave) }) { Text("Ir para bancada") }
                            }
                        }
                        DocumentoTab(sessao, doc.codigo, onAbrirArquivo = { abrirLinkDocumento(doc.codigo, it) })
                    }
                    chat != null -> ChatAberto(sessao, chat, { atencao = true }, ::abrirPedidoArquivo)
                    destino == Destino.DOCUMENTOS -> estados.SaveableStateProvider("documentos") {
                        DocumentosScreen(repo, atualizar, paginasDocumentos) { documento = it }
                    }
                    destino == Destino.CONVERSAS -> estados.SaveableStateProvider("conversas") {
                        ConversasScreen(repo, atualizar, paginasConversas, ::abrirChat)
                    }
                    destino == Destino.SWARM -> SwarmScreen(sessao, canal) { canal = it }
                    mesa == null -> AvisoBancada("Bancadas indisponíveis", "Confira a conexão com a Rede Pessoal.",
                        "Atualizar", ::recarregar)
                    aba == null -> AvisoBancada("Esta bancada está vazia",
                        "Abra um documento ou inicie um terminal para começar.", "+ Abrir nesta bancada") { adicionar = true }
                    else -> estados.SaveableStateProvider("${mesa.chave}:${aba.identidade}") {
                        val tipo = aba.tipo.lowercase()
                        when {
                            tipo == "documento" && ref != null ->
                                DocumentoTab(sessao, ref, onAbrirArquivo = { abrirLinkDocumento(ref, it) })
                            tipo == "terminal" && ref != null -> TerminalTab(sessao, ref)
                            tipo == "terminal" -> AvisoBancada(
                                "Sessão de terminal encerrada no PC",
                                "Esta sessão já não está disponível.",
                                if (somenteLeitura) "Ver bancadas" else "Novo terminal bash",
                            ) {
                                if (somenteLeitura) escopo.launch { gaveta.open() } else novoTerminal(mesa.chave)
                            }
                            tipo in listOf("chat", "conversa") && ref != null -> {
                                val resumo = conversas.find { it.id == ref } ?: ConversaResumo(
                                    ref, aba.titulo, pc.deviceId, CapacidadesConversa(responder = false),
                                    agente = aba.agente, emAndamento = aba.emAndamento)
                                ChatAberto(sessao, resumo, { atencao = true }, ::abrirPedidoArquivo)
                            }
                            tipo == "arquivo" && suportaArquivoMidia && aba.arquivoLegivel == true -> {
                                val caminhoAba = aba.arquivoCaminho ?: aba.refId ?: aba.titulo
                                val pedidoAba =
                                    PedidoArquivo(
                                        caminho = caminhoAba,
                                        origem = ORIGEM_ABA_BANCADA,
                                        abaId = aba.abaId ?: aba.refId,
                                        titulo = aba.titulo.ifBlank { caminhoAba.substringAfterLast('/') },
                                    )
                                ConteudoVisualizadorArquivo(
                                    repo = repo,
                                    pedido = pedidoAba,
                                    embutido = true,
                                    gatilhoRecarregar = recarregarAbaArquivo,
                                    onAbrirArquivo = ::abrirPedidoArquivo,
                                    onFallbackTelaRemota = ::verPc,
                                )
                            }
                            tipo == "arquivo" && (suportaArquivoMidia || aba.arquivoLegivel == false) -> AvisoBancada(
                                aba.titulo.ifBlank { rotuloTipoAba(tipo) },
                                "Esta aba aponta para uma pasta ou arquivo não legível neste aparelho. Acompanhe pela tela remota.",
                                "Ver tela do ${pc.nome}",
                                ::verPc,
                            )
                            tipo == "arquivo" &&
                                !suportaArquivoMidia &&
                                aba.arquivoCaminho != null &&
                                RpcCompanionRepository.caminhoRelativoSeguro(aba.arquivoCaminho) -> {
                                val pedidoFallback =
                                    PedidoArquivo(
                                        caminho = aba.arquivoCaminho,
                                        origem = ORIGEM_PASTA_TRABALHO,
                                        titulo = aba.titulo.ifBlank { aba.arquivoCaminho.substringAfterLast('/') },
                                    )
                                ConteudoVisualizadorArquivo(
                                    repo = repo,
                                    pedido = pedidoFallback,
                                    embutido = true,
                                    gatilhoRecarregar = recarregarAbaArquivo,
                                    onAbrirArquivo = ::abrirPedidoArquivo,
                                    onFallbackTelaRemota = ::verPc,
                                )
                            }
                            tipo == "arquivo" -> AvisoBancada(
                                aba.titulo.ifBlank { rotuloTipoAba(tipo) },
                                "Este dispositivo da Rede Pessoal ainda não suporta abrir abas de arquivo diretamente. Acompanhe pela tela remota.",
                                "Ver tela do ${pc.nome}",
                                ::verPc,
                            )
                            else -> AvisoBancada(aba.titulo.ifBlank { rotuloTipoAba(tipo) },
                                "Esta aba está aberta na Rede Pessoal. Acompanhe o conteúdo pela tela remota.",
                                "Ver tela do ${pc.nome}", ::verPc)
                        }
                    }
                }
            }
        }
    }
    if (adicionar && mesa != null) ModalBottomSheet(onDismissRequest = { adicionar = false },
        containerColor = cores.surfaceRaised) {
        Column(Modifier.padding(margem)) {
            Text("Abrir na bancada", style = tipos.titleLarge)
            Linha(Icons.Outlined.Description, "Documentos") { navegar(Destino.DOCUMENTOS) }
            Linha(Icons.Outlined.ChatBubbleOutline, "Conversas") { navegar(Destino.CONVERSAS) }
            if (!somenteLeitura && capacidades.suportaMesas()) Linha(Icons.Outlined.Terminal, "Novo terminal bash") {
                novoTerminal(mesa.chave)
            }
        }
    }
    pilhaArquivos.lastOrNull()?.let { pedidoAtual ->
        VisualizadorArquivoScreen(
            repo = repo,
            pedido = pedidoAtual,
            atencao = { atencao = true },
            voltar = { pilhaArquivos = pilhaArquivos.dropLast(1) },
            onAbrirOutroArquivo = ::abrirPedidoArquivo,
        )
    }
    telaNome?.let {
        TelaRemotaScreen(sessao, telaId, it, nome, pendencias.size, { atencao = true }) { telaNome = null }
    }
    if (preferencias) FolhaConexao(sessao, estado, ::verTela) { preferencias = false }
    if (atencao) FolhaAtencao(sessao, { atencao = false }, ::swarm) { p ->
        atencao = false
        pilhaArquivos = emptyList()
        telaNome = null
        val conversa = conversas.find { it.id == p.destino } ?: ConversaResumo(
            p.destino, p.titulo, pc.deviceId, CapacidadesConversa(responder = false),
            mesaChave = p.mesaChave, agente = p.agente,
        )
        navegar(Destino.CONVERSAS)
        abrirChat(conversa)
    }
}

@Composable
private fun BannerStatusConexao(
    reconectando: Boolean,
    erro: String?,
    aoReconectar: () -> Unit,
    aoDispensar: () -> Unit,
) {
    val fundo = if (reconectando) cores.atencao.copy(alpha = 0.14f) else cores.erro.copy(alpha = 0.14f)
    val destaque = if (reconectando) cores.sobreAtencao else cores.sobreErro
    Row(
        Modifier.fillMaxWidth()
            .background(fundo)
            .padding(horizontal = margem, vertical = 6.dp)
            .testTag(if (reconectando) "banner_reconectando" else "banner_erro_rpc"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (reconectando) {
            CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp, color = destaque)
        } else {
            Icon(Icons.Outlined.ErrorOutline, null, Modifier.size(16.dp), tint = destaque)
        }
        Text(
            if (reconectando) "Reconectando à Rede Pessoal…" else erro.orEmpty(),
            Modifier.weight(1f),
            style = tipos.labelMedium,
            color = cores.textPrimary,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        TextButton(
            onClick = aoReconectar,
            contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
            modifier = Modifier.testTag("btn_banner_reconectar"),
        ) {
            Text(
                if (reconectando) "Tentar agora" else "Reconectar",
                style = tipos.labelMedium,
                color = cores.link,
            )
        }
        if (!reconectando) {
            IconButton(
                onClick = aoDispensar,
                modifier = Modifier.size(28.dp).testTag("btn_banner_dispensar"),
            ) {
                Icon(Icons.Outlined.Close, "Dispensar aviso", Modifier.size(16.dp), tint = cores.textSecondary)
            }
        }
    }
    HorizontalDivider(color = cores.outline)
}

@Composable
private fun ChatAberto(sessao: Sessao, conversa: ConversaResumo, atencao: () -> Unit, arquivo: (PedidoArquivo) -> Unit) {
    key(conversa.id) {
        LaunchedEffect(conversa.id) { sessao.repo.abrirConversa(conversa.id) }
        LaunchedEffect(conversa.id, conversa.temPastaTrabalho) {
            if (conversa.temPastaTrabalho) sessao.repo.listarPasta("")
        }
        ConversaTab(sessao, conversa, atencao, arquivo)
    }
}
