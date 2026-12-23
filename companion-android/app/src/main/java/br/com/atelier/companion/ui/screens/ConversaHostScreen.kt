package br.com.atelier.companion.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.pager.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.notifications.TipoAlerta
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ConversaHostScreen(sessao: Sessao, estado: EstadoConexao) {
    val repo = sessao.repo
    val conversas by repo.conversas.collectAsState()
    val mesas by repo.mesas.collectAsState()
    val mesaAtiva by repo.mesaAtiva.collectAsState()
    val terminais by repo.terminais.collectAsState()
    val pendencias by repo.pendencias.collectAsState()
    val carregando by repo.carregandoConversas.collectAsState()
    val workspaces by repo.workspacesAutorizados.collectAsState()
    var id by rememberSaveable { mutableStateOf<String?>(conversas.firstOrNull()?.id) }

    val mesaAtual =
        remember(mesas, mesaAtiva) {
            mesas.firstOrNull { it.chave == mesaAtiva } ?: mesas.firstOrNull()
        }
    val conversasDaMesa =
        remember(conversas, mesaAtual) {
            if (mesaAtual == null) {
                conversas
            } else {
                val temVinculoMesa = conversas.any { it.mesaChave != null }
                val idsNasAbas =
                    mesaAtual.abas
                        .filter { it.tipo.equals("conversa", ignoreCase = true) }
                        .mapNotNull { it.refId }
                        .toSet()
                when {
                    temVinculoMesa ->
                        conversas.filter {
                            it.mesaChave == mesaAtual.chave ||
                                (mesaAtual.chave == "geral" && it.mesaChave == null) ||
                                it.id in idsNasAbas
                        }
                    idsNasAbas.isNotEmpty() -> conversas.filter { it.id in idsNasAbas }
                    else -> conversas
                }
            }
        }
    // Lista vazia (ainda carregando ou bancada sem conversa) ou `id` que sumiu: nunca lança.
    val conversa =
        if (mesaAtual == null) escolherConversa(conversas, id)
        else escolherConversa(conversasDaMesa, id)
    LaunchedEffect(conversasDaMesa, conversa?.id) {
        if (conversa != null && id != conversa.id) id = conversa.id
    }
    // Assina o streaming e carrega o plano da conversa exibida (inclusive a primeira, na conexão).
    LaunchedEffect(conversa?.id) { conversa?.id?.let { repo.abrirConversa(it) } }

    val gaveta = rememberDrawerState(DrawerValue.Closed)
    val paginas = rememberPagerState { 5 }
    val escopo = rememberCoroutineScope()
    var arquivo by rememberSaveable { mutableStateOf<String?>(null) }
    var swarm by rememberSaveable { mutableStateOf<String?>(null) }
    var preferencias by rememberSaveable { mutableStateOf(false) }
    var mostrarAbasSheet by rememberSaveable { mutableStateOf(false) }
    var telaRemotaAberta by rememberSaveable { mutableStateOf(false) }
    var telaRemotaParId by rememberSaveable { mutableStateOf<String?>(null) }
    var telaRemotaParNome by rememberSaveable { mutableStateOf("") }
    var foco by remember { mutableStateOf<TipoPendencia?>(null) }

    fun abrirTelaRemota(parId: String?, parNome: String) {
        telaRemotaParId = parId
        telaRemotaParNome = parNome
        telaRemotaAberta = true
        escopo.launch { gaveta.close() }
    }

    fun abrirConversa(destino: String, pendencia: TipoPendencia? = null) {
        val alvo = conversas.firstOrNull { it.id == destino }
        val chaveDestino = alvo?.mesaChave
        if (chaveDestino != null && chaveDestino != mesaAtiva) {
            escopo.launch { repo.selecionarMesa(chaveDestino) }
        }
        id = destino
        foco = pendencia
        swarm = null
        arquivo = null
        escopo.launch {
            paginas.scrollToPage(0)
            gaveta.close()
        }
    }

    fun selecionarBancada(chave: String) {
        swarm = null
        arquivo = null
        escopo.launch {
            repo.selecionarMesa(chave)
            gaveta.close()
        }
    }

    fun abrirAbaDaBancada(aba: AbaMesa) {
        mostrarAbasSheet = false
        when (aba.tipo.lowercase()) {
            "conversa" -> {
                val alvo = aba.refId
                if (!alvo.isNullOrBlank()) id = alvo
                escopo.launch { paginas.animateScrollToPage(0) }
            }
            "documento" -> {
                val codigo = aba.refId ?: mesaAtual?.documentoCodigo
                if (!codigo.isNullOrBlank()) {
                    sessao.executar { carregarDocumento(codigo) }
                }
                escopo.launch { paginas.animateScrollToPage(2) }
            }
            "terminal" -> {
                val termId = aba.refId
                if (!termId.isNullOrBlank()) {
                    sessao.executar { assinarTerminal(termId) }
                }
                escopo.launch { paginas.animateScrollToPage(3) }
            }
            "arquivo" -> {
                escopo.launch { paginas.animateScrollToPage(4) }
            }
        }
    }

    fun abrirSwarm(destino: String) {
        swarm = destino
        escopo.launch { gaveta.close() }
    }

    fun atender(p: PendenciaAtencao) {
        if (p.tipo == TipoPendencia.AJUDA) abrirSwarm(p.destino)
        else abrirConversa(p.destino, p.tipo)
    }

    val destino by sessao.destino.collectAsState()
    LaunchedEffect(destino) {
        val d = destino ?: return@LaunchedEffect
        when (d.tipo) {
            TipoAlerta.AJUDA_SWARM -> d.canalUuid?.let(::abrirSwarm)
            TipoAlerta.PERGUNTA,
            TipoAlerta.PERMISSAO ->
                d.conversaUuid
                    ?.takeIf { alvo -> conversas.any { it.id == alvo } }
                    ?.let {
                        abrirConversa(
                            it,
                            if (d.tipo == TipoAlerta.PERGUNTA) TipoPendencia.PERGUNTA
                            else TipoPendencia.PERMISSAO,
                        )
                    }
            TipoAlerta.SEGURANCA_REDE -> preferencias = true
        }
        sessao.consumirDestino()
    }

    LaunchedEffect(gaveta.isOpen) {
        if (gaveta.isOpen) {
            escopo.launch { repo.atualizarMesas() }
            repo.atualizarSwarm()
        }
    }

    BackHandler(paginas.currentPage != 0 && gaveta.isClosed) {
        escopo.launch { paginas.animateScrollToPage(0) }
    }
    ModalNavigationDrawer(
        drawerState = gaveta,
        gesturesEnabled = gaveta.isOpen,
        drawerContent = {
            ModalDrawerSheet(drawerContainerColor = cores.frame, windowInsets = WindowInsets(0)) {
                GavetaContexto(
                    repo = repo,
                    atual = conversa?.id.orEmpty(),
                    abrir = { abrirConversa(it) },
                    atender = ::atender,
                    swarm = ::abrirSwarm,
                    trocarWorkspace = { ws ->
                        id = null
                        escopo.launch { repo.selecionarWorkspace(ws) }
                    },
                    selecionarMesa = ::selecionarBancada,
                    pcConectadoNome = estado.mandatario.nome,
                    aoVerTela = {
                        abrirTelaRemota(
                            estado.mandatario.deviceId.takeIf { it.isNotBlank() },
                            estado.mandatario.nome,
                        )
                    },
                ) {
                    preferencias = true
                }
            }
        },
    ) {
        Column(Modifier.testTag("tela_conversa_host")) {
            AtelierTopBar(
                conversa = conversa,
                estado = estado,
                total = pendencias.size,
                menu = { escopo.launch { gaveta.open() } },
                preferencias = { preferencias = true },
                carregando = carregando,
                mesaAtual = mesaAtual,
            )
            if (workspaces.isEmpty()) {
                AguardandoWorkspaces()
                return@Column
            }
            if (conversa == null && mesaAtual == null) {
                SemConversa(carregando) { escopo.launch { repo.recarregarConversas() } }
                return@Column
            }
            ContextTabs(
                listOf("Conversa", "Tarefas", "Documento", "Terminal", "Arquivos"),
                paginas.currentPage,
            ) {
                escopo.launch { paginas.animateScrollToPage(it) }
            }
            val mostrarFaixaChats = paginas.currentPage == 0 && conversasDaMesa.size > 1
            val totalAbas = mesaAtual?.abas?.size ?: 0
            if (mostrarFaixaChats || totalAbas > 0) {
                FaixaChatsEAbas(
                    conversasDaMesa = if (mostrarFaixaChats) conversasDaMesa else emptyList(),
                    conversaAtualId = conversa?.id,
                    totalAbas = totalAbas,
                    aoEscolherConversa = { escolhida -> id = escolhida },
                    aoAbrirFolhaAbas = { mostrarAbasSheet = true },
                )
            }
            HorizontalPager(
                paginas,
                Modifier.weight(1f),
                verticalAlignment = Alignment.Top,
                beyondViewportPageCount = 1,
            ) { pagina ->
                when (pagina) {
                    0 ->
                        if (conversa != null) {
                            key(conversa.id) {
                                ConversaTab(sessao, conversa, foco, { foco = null }) {
                                    arquivo = it
                                }
                            }
                        } else {
                            SemConversa(carregando) { escopo.launch { repo.recarregarConversas() } }
                        }
                    1 ->
                        if (conversa != null) {
                            key(conversa.id) { TarefasTab(repo, conversa, ::atender) }
                        } else {
                            Text(
                                "Nenhum plano ou tarefa nesta bancada.",
                                Modifier.padding(margem).testTag("aba_conteudo_tarefas"),
                                color = cores.textSecondary,
                            )
                        }
                    2 ->
                        DocumentoTab(
                            sessao = sessao,
                            mesa = mesaAtual,
                            conversasDaMesa = conversasDaMesa,
                            terminaisDaMesa = terminais,
                            visivel =
                                paginas.currentPage == 2 &&
                                    arquivo == null &&
                                    gaveta.isClosed &&
                                    swarm == null,
                            aoAbrirAba = ::abrirAbaDaBancada,
                            aoAbrirConversa = { cid ->
                                id = cid
                                escopo.launch { paginas.animateScrollToPage(0) }
                            },
                            aoAbrirTerminal = { tid ->
                                if (!tid.isNullOrBlank()) {
                                    sessao.executar { assinarTerminal(tid) }
                                }
                                escopo.launch { paginas.animateScrollToPage(3) }
                            },
                        )
                    3 ->
                        TerminalTab(
                            sessao = sessao,
                            mesaChave = mesaAtual?.chave ?: "geral",
                            visivel =
                                paginas.currentPage == 3 &&
                                    arquivo == null &&
                                    gaveta.isClosed &&
                                    swarm == null,
                        )
                    4 ->
                        if (conversa != null) {
                            key(conversa.id) {
                                ArquivosTab(
                                    sessao,
                                    conversa,
                                    paginas.currentPage == 4 &&
                                        arquivo == null &&
                                        gaveta.isClosed &&
                                        swarm == null,
                                    { arquivo = it },
                                ) {
                                    escopo.launch { paginas.animateScrollToPage(0) }
                                }
                            }
                        } else {
                            Text(
                                "Esta bancada ainda não tem pasta de trabalho de conversa.",
                                Modifier.padding(margem).testTag("aba_conteudo_arquivos"),
                                color = cores.textSecondary,
                            )
                        }
                }
            }
        }
    }
    if (mostrarAbasSheet && mesaAtual != null) {
        FolhaAbasBancada(
            mesa = mesaAtual,
            aoSelecionar = ::abrirAbaDaBancada,
            aoFechar = { mostrarAbasSheet = false },
        )
    }
    arquivo?.let { VisualizadorArquivoScreen(repo, it) { arquivo = null } }
    swarm?.let { SwarmScreen(sessao, it) { swarm = null } }
    if (telaRemotaAberta) {
        TelaRemotaScreen(
            sessao = sessao,
            parDeviceId = telaRemotaParId,
            parNome = telaRemotaParNome.ifBlank { estado.mandatario.nome },
            onFechar = { telaRemotaAberta = false },
        )
    }
    if (preferencias) {
        FolhaConexao(
            sessao = sessao,
            estado = estado,
            aoVerTela = { parId, parNome -> abrirTelaRemota(parId, parNome) },
        ) {
            preferencias = false
        }
    }
}

@Composable
private fun FaixaChatsEAbas(
    conversasDaMesa: List<ConversaResumo>,
    conversaAtualId: String?,
    totalAbas: Int,
    aoEscolherConversa: (String) -> Unit,
    aoAbrirFolhaAbas: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 12.dp, vertical = 4.dp)
            .testTag("faixa_chats_bancada"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        conversasDaMesa.forEach { c ->
            val selecionada = c.id == conversaAtualId
            FilterChip(
                selected = selecionada,
                onClick = { aoEscolherConversa(c.id) },
                leadingIcon =
                    c.agente?.let { ag ->
                        { IconeAgente(ag, tamanho = 16.dp) }
                    },
                trailingIcon =
                    if (c.emAndamento) {
                        {
                            CircularProgressIndicator(
                                Modifier.size(12.dp),
                                strokeWidth = 1.5.dp,
                                color = cores.link,
                            )
                        }
                    } else null,
                label = {
                    Text(
                        c.titulo,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        style = tipos.labelMedium,
                    )
                },
                modifier = Modifier.testTag("chip_chat_${c.id}"),
            )
        }
        if (totalAbas > 0) {
            AssistChip(
                onClick = aoAbrirFolhaAbas,
                leadingIcon = { Icon(Icons.Outlined.Tab, null, Modifier.size(15.dp)) },
                label = { Text("Abas ($totalAbas)", style = tipos.labelMedium, maxLines = 1) },
                modifier = Modifier.testTag("btn_abas_bancada"),
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FolhaAbasBancada(
    mesa: MesaResumo,
    aoSelecionar: (AbaMesa) -> Unit,
    aoFechar: () -> Unit,
) {
    ModalBottomSheet(
        onDismissRequest = aoFechar,
        containerColor = cores.surfaceRaised,
    ) {
        Column(
            Modifier.fillMaxWidth()
                .padding(horizontal = margem)
                .padding(bottom = 24.dp)
                .testTag("folha_abas_bancada"),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text("Abas abertas em ${mesa.titulo}", style = tipos.titleMedium)
            Text(
                "Toque em uma conversa, documento ou terminal para ir direto a ele.",
                style = tipos.labelMedium,
                color = cores.textSecondary,
            )
            Spacer(Modifier.height(4.dp))
            LazyColumn(Modifier.heightIn(max = 360.dp)) {
                items(mesa.abas) { aba ->
                    val navegavel = aba.tipo.lowercase() in ABAS_NAVEGAVEIS
                    Linha(
                        icone = iconeDaAba(aba.tipo),
                        titulo = aba.titulo.ifBlank { rotuloTipoAba(aba.tipo) },
                        detalhe =
                            listOfNotNull(
                                    rotuloTipoAba(aba.tipo),
                                    if (aba.ativa) "ativa no PC" else null,
                                    if (!navegavel) "aberta no PC" else null,
                                )
                                .joinToString(" · "),
                        destaque = aba.ativa,
                        fim = {
                            if (navegavel) {
                                Icon(
                                    Icons.Outlined.ChevronRight,
                                    null,
                                    tint = cores.textSecondary,
                                )
                            }
                        },
                    ) {
                        if (navegavel) aoSelecionar(aba)
                    }
                }
            }
        }
    }
}

/**
 * Conectado, mas o PC ainda não liberou nenhum Workspace a este celular (ingresso direto recém-aceito).
 * Sem erro e sem reiniciar: o push `companion_estado_rede` preenche a tela assim que o Paulo liberar.
 */
@Composable
private fun AguardandoWorkspaces() {
    Column(
        Modifier.fillMaxSize().padding(margem).testTag("aguardando_workspaces"),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp)
        Spacer(Modifier.height(16.dp))
        Text(
            "Conectado ao Warp. Libere um Workspace para este celular em qualquer PC da rede — ele aparece aqui na hora.",
            style = tipos.titleMedium,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(8.dp))
        Text(
            "Conectado ao Warp · Aguardando você autorizar um Workspace em qualquer PC da rede",
            style = tipos.labelMedium,
            color = cores.textSecondary,
            textAlign = TextAlign.Center,
        )
    }
}

/** Corpo da tela enquanto não há conversa a mostrar; cabeçalho e gaveta continuam acessíveis. */
@Composable
private fun SemConversa(carregando: Boolean, atualizar: () -> Unit) {
    Column(
        Modifier.fillMaxSize().padding(margem).testTag("conversa_vazia"),
        verticalArrangement = Arrangement.Center,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        if (carregando) {
            CircularProgressIndicator(Modifier.testTag("conversa_carregando"))
            Spacer(Modifier.height(16.dp))
            Text("Carregando as conversas do workspace…", color = cores.textSecondary)
        } else {
            Text(
                "Nenhuma conversa neste workspace ainda",
                style = tipos.titleMedium,
                textAlign = TextAlign.Center,
            )
            TextButton(atualizar, Modifier.testTag("btn_atualizar_conversas")) { Text("Atualizar") }
        }
    }
}
