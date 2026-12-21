package br.com.atelier.companion.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun SwarmScreen(sessao: Sessao, inicio: String, fechar: () -> Unit) {
    val canais by sessao.repo.canais.collectAsState()
    val mensagens by sessao.repo.mensagens.collectAsState()
    var escolhido by rememberSaveable(inicio) { mutableStateOf(inicio) }
    val canal = canais.find { it.id == escolhido }
    var diretas by rememberSaveable { mutableStateOf(inicio == "diretas" || canal?.direta == true) }
    fun voltar() {
        if (canal == null) fechar() else escolhido = ""
    }
    BackHandler { voltar() }
    LaunchedEffect(Unit) { sessao.repo.atualizarSwarm() }
    LaunchedEffect(canal?.id) { if (canal != null) sessao.repo.abrirCanalSwarm(canal.id) }
    LaunchedEffect(canal?.id) { if (canal != null) sessao.repo.marcarLido(canal.id) }
    Surface(Modifier.fillMaxSize().testTag("tela_swarm")) {
        Column {
            AcoesTopo(canal?.nome ?: "Swarm", ::voltar)
            if (canal == null) {
                ContextTabs(listOf("Canais", "Conversas diretas"), if (diretas) 1 else 0) {
                    diretas = it == 1
                }
                LazyColumn(contentPadding = PaddingValues(margem)) {
                    items(canais.filter { it.direta == diretas }) { c ->
                        val ajuda = mensagens.any { it.canal == c.id && it.ajuda }
                        Linha(
                            if (c.direta) Icons.Outlined.Person else Icons.Outlined.Tag,
                            c.nome,
                            "${c.trabalhando} em atividade" +
                                if (ajuda) " · Precisa de ajuda" else "",
                            ajuda,
                            {
                                if (c.novas > 0)
                                    Badge(
                                        containerColor = cores.primary,
                                        contentColor = cores.onPrimary,
                                    ) {
                                        Text("${c.novas}")
                                    }
                            },
                        ) {
                            escolhido = c.id
                        }
                    }
                }
            } else {
                val fio = mensagens.filter { it.canal == escolhido }
                val lista = rememberLazyListState()
                LaunchedEffect(fio.size) {
                    if (fio.isNotEmpty()) lista.animateScrollToItem(fio.lastIndex)
                }
                LazyColumn(
                    Modifier.weight(1f),
                    state = lista,
                    contentPadding = PaddingValues(margem),
                    verticalArrangement = Arrangement.spacedBy(24.dp),
                ) {
                    items(fio) { mensagem ->
                        MensagemCanal(mensagem) { texto ->
                            sessao.executar { responderAjudaSwarm(canal.id, texto) }
                        }
                    }
                }
                key(canal.id) {
                    VoiceComposer(CapacidadesConversa(enviar = true), false, true, {}) {
                        sessao.executar { responderAjudaSwarm(canal.id, it) }
                    }
                }
            }
        }
    }
}
