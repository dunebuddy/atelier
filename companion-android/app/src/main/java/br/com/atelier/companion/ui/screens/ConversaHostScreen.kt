package br.com.atelier.companion.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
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
    val pendencias by repo.pendencias.collectAsState()
    val carregando by repo.carregandoConversas.collectAsState()
    val workspaces by repo.workspacesAutorizados.collectAsState()
    var id by rememberSaveable { mutableStateOf<String?>(conversas.firstOrNull()?.id) }
    // Lista vazia (ainda carregando ou workspace sem conversa) ou `id` que sumiu: nunca lança.
    val conversa = escolherConversa(conversas, id)
    LaunchedEffect(conversas, conversa?.id) {
        if (conversa != null && id != conversa.id) id = conversa.id
    }
    // Assina o streaming e carrega o plano da conversa exibida (inclusive a primeira, na conexão).
    LaunchedEffect(conversa?.id) { conversa?.id?.let { repo.abrirConversa(it) } }
    val gaveta = rememberDrawerState(DrawerValue.Closed)
    val paginas = rememberPagerState { 3 }
    val escopo = rememberCoroutineScope()
    var arquivo by rememberSaveable { mutableStateOf<String?>(null) }
    var swarm by rememberSaveable { mutableStateOf<String?>(null) }
    var preferencias by rememberSaveable { mutableStateOf(false) }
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
        id = destino
        foco = pendencia
        swarm = null
        arquivo = null
        escopo.launch {
            paginas.scrollToPage(0)
            gaveta.close()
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

    LaunchedEffect(gaveta.isOpen) { if (gaveta.isOpen) repo.atualizarSwarm() }

    BackHandler(paginas.currentPage != 0 && gaveta.isClosed) {
        escopo.launch { paginas.animateScrollToPage(0) }
    }
    ModalNavigationDrawer(
        drawerState = gaveta,
        gesturesEnabled = gaveta.isOpen,
        drawerContent = {
            ModalDrawerSheet(drawerContainerColor = cores.frame, windowInsets = WindowInsets(0)) {
                GavetaContexto(
                    repo,
                    conversa?.id.orEmpty(),
                    { abrirConversa(it) },
                    ::atender,
                    ::abrirSwarm,
                    trocarWorkspace = { ws ->
                        id = null
                        escopo.launch { repo.selecionarWorkspace(ws) }
                    },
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
                conversa,
                estado,
                pendencias.size,
                { escopo.launch { gaveta.open() } },
                { preferencias = true },
                carregando,
            )
            if (workspaces.isEmpty()) {
                AguardandoWorkspaces()
                return@Column
            }
            if (conversa == null) {
                SemConversa(carregando) { escopo.launch { repo.recarregarConversas() } }
                return@Column
            }
            ContextTabs(listOf("Conversa", "Tarefas", "Arquivos"), paginas.currentPage) {
                escopo.launch { paginas.animateScrollToPage(it) }
            }
            HorizontalPager(
                paginas,
                Modifier.weight(1f),
                verticalAlignment = Alignment.Top,
                beyondViewportPageCount = 1,
            ) { pagina ->
                key(conversa.id) {
                    when (pagina) {
                        0 -> ConversaTab(sessao, conversa, foco, { foco = null }) { arquivo = it }
                        1 -> TarefasTab(repo, conversa, ::atender)
                        2 ->
                            ArquivosTab(
                                sessao,
                                conversa,
                                paginas.currentPage == 2 &&
                                    arquivo == null &&
                                    gaveta.isClosed &&
                                    swarm == null,
                                { arquivo = it },
                            ) {
                                escopo.launch { paginas.animateScrollToPage(0) }
                            }
                    }
                }
            }
        }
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
