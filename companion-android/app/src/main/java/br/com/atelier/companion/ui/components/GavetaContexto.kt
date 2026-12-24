package br.com.atelier.companion.ui.components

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
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import androidx.compose.foundation.shape.CircleShape

enum class Destino(val titulo: String) {
    BANCADA("Bancada"), DOCUMENTOS("Documentos"), CONVERSAS("Conversas"), SWARM("Swarm")
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun GavetaContexto(
    repo: CompanionRepository,
    estado: EstadoConexao,
    destino: Destino,
    escolher: (Destino) -> Unit,
    selecionarMesa: (String) -> Unit,
    trocarWorkspace: (String) -> Unit,
    conectar: (String) -> Unit,
    aoVerTela: () -> Unit,
    preferencias: () -> Unit,
) {
    val ids by repo.workspacesAutorizados.collectAsState()
    val detalhes by repo.escoposDetalhe.collectAsState()
    val atual by repo.workspaceAtivo.collectAsState()
    val nome = rotuloWorkspace(atual, ids, detalhes)
    val mesas by repo.mesas.collectAsState()
    val ativa by repo.mesaAtiva.collectAsState()
    val canais by repo.canais.collectAsState()
    val pares by repo.paresRede.collectAsState()
    val (abertas, guardadas) = mesas.separarBancadas()
    var expandir by remember(atual) { mutableStateOf(false) }
    var workspaces by remember { mutableStateOf(false) }
    var computadores by remember { mutableStateOf(false) }
    val pc = estado.mandatario
    Column(Modifier.fillMaxHeight().padding(horizontal = margem).testTag("gaveta_contexto")) {
        Row(Modifier.fillMaxWidth().clickable { workspaces = true }.padding(vertical = 16.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(Modifier.size(40.dp).background(cores.primary, CircleShape), Alignment.Center) {
                Text(nome.take(1).uppercase(), style = tipos.titleMedium, color = cores.onPrimary)
            }
            Text(nome, Modifier.weight(1f), style = tipos.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Icon(Icons.Outlined.ExpandMore, "Trocar Workspace")
        }
        HorizontalDivider()
        LazyColumn(Modifier.weight(1f)) {
            item { Secao("Bancadas abertas") }
            items(abertas) { mesa ->
                LinhaBancada(mesa, destino == Destino.BANCADA && ativa == mesa.chave, selecionarMesa)
            }
            if (guardadas.isNotEmpty()) {
                item {
                    Linha(if (expandir) Icons.Outlined.ExpandMore else Icons.Outlined.ChevronRight,
                        "Guardadas (${guardadas.size})") { expandir = !expandir }
                }
                if (expandir) items(guardadas) { mesa ->
                    LinhaBancada(mesa, destino == Destino.BANCADA && ativa == mesa.chave, selecionarMesa)
                }
            }
            item { Secao("Workspace") }
            items(listOf(Destino.DOCUMENTOS, Destino.CONVERSAS, Destino.SWARM)) { tela ->
                val icone = when (tela) {
                    Destino.CONVERSAS -> Icons.Outlined.ChatBubbleOutline
                    Destino.SWARM -> Icons.Outlined.Hive
                    else -> Icons.Outlined.Description
                }
                Linha(icone, tela.titulo, destaque = destino == tela, fim = {
                    val novas = canais.sumOf { it.novas }
                    if (tela == Destino.SWARM && novas > 0) Badge(containerColor = cores.primary,
                        contentColor = cores.onPrimary) { Text("$novas") }
                }) { escolher(tela) }
            }
        }
        HorizontalDivider()
        Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
            Row(Modifier.weight(1f).clickable { computadores = true }.height(48.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                PontoConexao(!estado.reconectando)
                Text(pc.nome, Modifier.weight(1f, false), maxLines = 1, overflow = TextOverflow.Ellipsis)
                Icon(Icons.Outlined.ChevronRight, "Computadores da Rede Pessoal")
            }
            OutlinedButton(aoVerTela, contentPadding = PaddingValues(horizontal = 12.dp)) {
                Icon(Icons.Outlined.DesktopWindows, null, Modifier.size(18.dp))
                Spacer(Modifier.width(6.dp))
                Text("Ver tela")
            }
            IconButton(preferencias, Modifier.testTag("btn_preferencias")) {
                Icon(Icons.Outlined.Settings, "Conexão e preferências")
            }
        }
    }
    if (workspaces || computadores) {
        ModalBottomSheet(onDismissRequest = { workspaces = false; computadores = false },
            containerColor = cores.surfaceRaised) {
            LazyColumn(contentPadding = PaddingValues(margem)) {
                item { Text(if (workspaces) "Workspaces" else "Computadores da Rede Pessoal", style = tipos.titleLarge) }
                if (workspaces) {
                    items(ids) { id ->
                        Linha(if (id == atual) Icons.Outlined.Check else Icons.Outlined.Folder,
                            rotuloWorkspace(id, ids, detalhes), destaque = id == atual) {
                            workspaces = false
                            trocarWorkspace(id)
                        }
                    }
                } else {
                    items(pares.ifEmpty { listOf(ParRede(pc.deviceId, pc.nome, emptyList(), !estado.reconectando, ids, true)) }) { par ->
                        val online = if (par.atual) !estado.reconectando else par.online
                        Linha(Icons.Outlined.Computer, par.nome,
                            if (!online) "Offline" else if (par.atual) "Online · conectado" else "Online",
                            fim = { PontoConexao(online) }) {
                            if (online && !par.atual) {
                                computadores = false
                                conectar(par.deviceId)
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LinhaBancada(mesa: MesaResumo, atual: Boolean, selecionar: (String) -> Unit) {
    Linha(if (mesa.chave == "geral") Icons.Outlined.Home else Icons.Outlined.Dashboard,
        mesa.titulo, destaque = atual, maxLinhas = 1,
        modifier = if (atual) Modifier.background(cores.primary.copy(alpha = .12f), formas.small) else Modifier,
        fim = { Text("${mesa.abas.size}", style = tipos.labelLarge, color = cores.textSecondary) },
    ) { selecionar(mesa.chave) }
}
