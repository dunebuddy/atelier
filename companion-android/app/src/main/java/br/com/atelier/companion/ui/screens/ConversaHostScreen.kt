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
    var id by rememberSaveable { mutableStateOf(conversas.first().id) }
    val conversa = conversas.first { it.id == id }
    val gaveta = rememberDrawerState(DrawerValue.Closed)
    val paginas = rememberPagerState { 3 }
    val escopo = rememberCoroutineScope()
    var arquivo by rememberSaveable { mutableStateOf<String?>(null) }
    var swarm by rememberSaveable { mutableStateOf<String?>(null) }
    var preferencias by rememberSaveable { mutableStateOf(false) }
    var foco by remember { mutableStateOf<TipoPendencia?>(null) }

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

    BackHandler(paginas.currentPage != 0 && gaveta.isClosed) {
        escopo.launch { paginas.animateScrollToPage(0) }
    }
    ModalNavigationDrawer(
        drawerState = gaveta,
        gesturesEnabled = gaveta.isOpen,
        drawerContent = {
            ModalDrawerSheet(drawerContainerColor = cores.frame, windowInsets = WindowInsets(0)) {
                GavetaContexto(repo, id, { abrirConversa(it) }, ::atender, ::abrirSwarm) {
                    preferencias = true
                }
            }
        },
    ) {
        Column(Modifier.testTag("tela_conversa_host")) {
            AtelierTopBar(conversa, estado, pendencias.size, { escopo.launch { gaveta.open() } }) {
                preferencias = true
            }
            ContextTabs(listOf("Conversa", "Arquivos", "Tarefas"), paginas.currentPage) {
                escopo.launch { paginas.animateScrollToPage(it) }
            }
            HorizontalPager(
                paginas,
                Modifier.weight(1f),
                verticalAlignment = Alignment.Top,
                beyondViewportPageCount = 1,
            ) { pagina ->
                key(id) {
                    when (pagina) {
                        0 -> ConversaTab(sessao, conversa, foco, { foco = null }) { arquivo = it }
                        1 ->
                            ArquivosTab(
                                sessao,
                                conversa,
                                paginas.currentPage == 1 &&
                                    arquivo == null &&
                                    gaveta.isClosed &&
                                    swarm == null,
                                { arquivo = it },
                            ) {
                                escopo.launch { paginas.animateScrollToPage(0) }
                            }
                        2 -> TarefasTab(repo, conversa, ::atender)
                    }
                }
            }
        }
    }
    arquivo?.let { VisualizadorArquivoScreen(repo, it) { arquivo = null } }
    swarm?.let { SwarmScreen(sessao, it) { swarm = null } }
    if (preferencias) FolhaConexao(sessao, estado) { preferencias = false }
}
