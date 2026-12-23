package br.com.atelier.companion.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun GavetaContexto(
    repo: CompanionRepository,
    atual: String,
    abrir: (String) -> Unit,
    atender: (PendenciaAtencao) -> Unit,
    swarm: (String) -> Unit,
    trocarWorkspace: (String) -> Unit = {},
    selecionarMesa: (String) -> Unit = {},
    pcConectadoNome: String? = null,
    aoVerTela: (() -> Unit)? = null,
    preferencias: () -> Unit,
) {
    var busca by rememberSaveable { mutableStateOf("") }
    var outros by rememberSaveable { mutableStateOf(false) }
    val conversas by repo.conversas.collectAsState()
    val mesas by repo.mesas.collectAsState()
    val mesaAtiva by repo.mesaAtiva.collectAsState()
    val pendencias by repo.pendencias.collectAsState()
    val canais by repo.canais.collectAsState()
    val workspaces by repo.workspacesAutorizados.collectAsState()
    val workspaceAtivo by repo.workspaceAtivo.collectAsState()
    val filtradas =
        conversas.filter { it.titulo.contains(busca, true) || it.id.contains(busca, true) }
    val mesasFiltradas =
        mesas.filter { m ->
            busca.isBlank() ||
                m.titulo.contains(busca, true) ||
                m.chave.contains(busca, true) ||
                (m.documentoCodigo?.contains(busca, true) == true) ||
                (m.documentoTipo?.contains(busca, true) == true) ||
                m.abas.any { it.titulo.contains(busca, true) }
        }
    val atencao =
        pendencias.filter { p ->
            p.titulo.contains(busca, true) ||
                p.destino.contains(busca, true) ||
                filtradas.any { it.id == p.destino }
        }
    LazyColumn(
        Modifier.fillMaxHeight().testTag("gaveta_contexto"),
        contentPadding = PaddingValues(horizontal = margem, vertical = 12.dp),
    ) {
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                AtelierMark(38.dp)
                Text(
                    "Atelier",
                    Modifier.weight(1f).padding(start = 8.dp),
                    style = tipos.headlineSmall,
                )
                IconButton(preferencias, Modifier.testTag("btn_gaveta_preferencias")) {
                    Icon(Icons.Outlined.Settings, "Conexão e preferências")
                }
            }
            Spacer(Modifier.height(12.dp))
            if (aoVerTela != null) {
                Linha(
                    Icons.Outlined.DesktopWindows,
                    "Ver tela",
                    pcConectadoNome,
                    destaque = false,
                    modifier = Modifier.testTag("btn_gaveta_ver_tela"),
                    aoTocar = aoVerTela,
                )
                Spacer(Modifier.height(6.dp))
            }
            if (workspaces.isNotEmpty()) {
                SeletorWorkspace(workspaces, workspaceAtivo, trocarWorkspace)
                Spacer(Modifier.height(12.dp))
            }
            OutlinedTextField(
                busca,
                { busca = it },
                Modifier.fillMaxWidth().testTag("campo_busca_gaveta"),
                singleLine = true,
                shape = formas.medium,
                leadingIcon = { Icon(Icons.Outlined.Search, null) },
                placeholder = { Text("Buscar no workspace") },
            )
            Secao("Precisando de você agora", atencao.size)
            if (atencao.isEmpty())
                Text("Nenhuma pendência", color = cores.textSecondary, style = tipos.bodyMedium)
        }
        items(atencao.sortedBy { it.tipo.ordinal }) { p ->
            Linha(
                when (p.tipo) {
                    TipoPendencia.PERMISSAO -> Icons.Outlined.Shield
                    TipoPendencia.PERGUNTA -> Icons.AutoMirrored.Outlined.HelpOutline
                    TipoPendencia.AJUDA -> Icons.Outlined.Forum
                },
                p.titulo,
                conversas.find { it.id == p.destino }?.titulo ?: "#${p.destino}",
                true,
            ) {
                atender(p)
            }
        }
        if (mesas.isNotEmpty()) {
            item { Secao("Bancadas", mesasFiltradas.size) }
            if (mesasFiltradas.isEmpty()) {
                item {
                    Text(
                        "Nenhuma bancada encontrada",
                        color = cores.textSecondary,
                        style = tipos.bodyMedium,
                    )
                }
            }
            items(mesasFiltradas, key = { "mesa_${it.chave}" }) { mesa ->
                val selecionada = mesa.chave == mesaAtiva
                val modLinha =
                    Modifier.testTag("mesa_${mesa.chave}")
                        .then(
                            if (selecionada)
                                Modifier.clip(formas.small)
                                    .background(cores.surfaceInset)
                                    .border(1.dp, cores.link.copy(alpha = 0.45f), formas.small)
                            else Modifier
                        )
                Linha(
                    icone =
                        if (mesa.documentoCodigo != null) Icons.Outlined.Description
                        else Icons.Outlined.SpaceDashboard,
                    titulo = mesa.titulo,
                    detalhe = detalheDaMesa(mesa),
                    destaque = selecionada,
                    modifier = modLinha,
                    fim = {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            if (mesa.conversasAtivas > 0) {
                                Box(
                                    Modifier.size(8.dp)
                                        .clip(CircleShape)
                                        .background(cores.sobreSucesso)
                                        .testTag("mesa_ativa_indicador_${mesa.chave}")
                                )
                            }
                            if (mesa.pendencias > 0) {
                                Badge(
                                    containerColor = cores.primary,
                                    contentColor = cores.onPrimary,
                                ) {
                                    Text("${mesa.pendencias}")
                                }
                            }
                        }
                    },
                ) {
                    selecionarMesa(mesa.chave)
                }
            }
        } else {
            // Fallback gracioso para servidores antigos que ainda não enviam `mesas`:
            val ativas =
                filtradas
                    .filter { it.ativa }
                    .sortedWith(
                        compareByDescending<ConversaResumo> { c ->
                                pendencias.any { it.destino == c.id }
                            }
                            .thenByDescending { it.emAndamento }
                    )
            item { Secao("Conversas ativas", ativas.size) }
            if (ativas.isEmpty())
                item {
                    Text(
                        "Nenhuma conversa ativa no PC",
                        color = cores.textSecondary,
                        style = tipos.bodyMedium,
                    )
                }
            items(ativas, key = { "ativa_${it.id}" }) { c ->
                val esperando = pendencias.any { it.destino == c.id }
                Linha(
                    if (c.id == atual) Icons.Outlined.RadioButtonChecked
                    else Icons.Outlined.ChatBubbleOutline,
                    c.titulo,
                    detalheDaConversa(c, esperando),
                    destaque = c.id == atual,
                    marca =
                        c.agente?.let { ag ->
                            {
                                Box(
                                    Modifier.size(22.dp)
                                        .then(
                                            if (c.id == atual)
                                                Modifier.border(1.5.dp, cores.link, CircleShape)
                                            else Modifier
                                        ),
                                    Alignment.Center,
                                ) {
                                    IconeAgente(ag, tamanho = 18.dp)
                                }
                            }
                        },
                    fim = {
                        if (c.emAndamento)
                            CircularProgressIndicator(
                                Modifier.size(16.dp).testTag("indicador_respondendo"),
                                strokeWidth = 2.dp,
                                color = cores.link,
                            )
                    },
                ) {
                    abrir(c.id)
                }
            }
            // Recentes só existe quando há conversa fechada no PC (não ativa).
            val recentes = filtradas.filter { !it.ativa }
            if (recentes.isNotEmpty()) {
                item { Secao("Recentes", recentes.size) }
                items(
                    if (busca.isNotBlank()) recentes else recentes.take(LIMITE_RECENTES),
                    key = { "recente_${it.id}" },
                ) { c ->
                    Linha(
                        if (c.id == atual) Icons.Outlined.RadioButtonChecked
                        else Icons.Outlined.ChatBubbleOutline,
                        c.titulo,
                        c.agente?.let(NomeAgente::formatar),
                        destaque = c.id == atual,
                    ) {
                        abrir(c.id)
                    }
                }
            }
        }
        item {
            TextButton({ outros = true }) { Text("Outros documentos…") }
            Secao("Swarm")
            listOf(false, true).forEach { direta ->
                val titulo = if (direta) "Conversas diretas" else "Canais"
                val grupo = canais.filter { it.direta == direta }
                if (titulo.contains(busca, true) || grupo.any { it.nome.contains(busca, true) }) {
                    val totalNovas = grupo.sumOf { it.novas }
                    Linha(
                        if (direta) Icons.Outlined.AlternateEmail else Icons.Outlined.Tag,
                        titulo,
                        fim = {
                            if (totalNovas > 0) Text(totalNovas.toString(), color = cores.link)
                        },
                    ) {
                        swarm(if (direta) "diretas" else "canais")
                    }
                }
            }
        }
    }
    if (outros)
        BuscaDocumentos(conversas, { outros = false }) {
            outros = false
            abrir(it)
        }
}

private const val LIMITE_RECENTES = 10

/** Troca de Workspace com um toque: uma pastilha por Workspace liberado pelo PC. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SeletorWorkspace(workspaces: List<String>, ativo: String?, trocar: (String) -> Unit) {
    Column(Modifier.testTag("seletor_workspace"), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text("Workspaces", style = tipos.labelMedium, color = cores.textSecondary)
        FlowRow(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            workspaces.forEach { id ->
                FilterChip(
                    selected = id == ativo,
                    onClick = { if (id != ativo) trocar(id) },
                    label = { Text(rotuloWorkspace(id, workspaces)) },
                    modifier = Modifier.testTag("chip_workspace_$id"),
                )
            }
        }
    }
}

/** Subtítulo da conversa ativa: `Antigravity · respondendo` / `· aguardando você` / `· ativa`. */
internal fun detalheDaConversa(c: ConversaResumo, esperando: Boolean): String =
    listOfNotNull(
            c.agente?.let(NomeAgente::formatar),
            when {
                c.emAndamento -> "respondendo"
                esperando -> "aguardando você"
                else -> "ativa"
            },
        )
        .joinToString(" · ")

/** Subtítulo da Bancada: `#4bbbee3 · Horizonte · 2 chats · 1 bash` ou `ativa`. */
internal fun detalheDaMesa(m: MesaResumo): String {
    val partes = mutableListOf<String>()
    m.documentoTipo?.takeIf { it.isNotBlank() }?.let(partes::add)
    m.documentoCodigo?.takeIf { it.isNotBlank() }?.let { partes.add("#$it") }
    if (m.totalConversas > 0) {
        partes.add(if (m.totalConversas == 1) "1 chat" else "${m.totalConversas} chats")
    }
    if (m.terminaisAtivos > 0) {
        partes.add(if (m.terminaisAtivos == 1) "1 bash" else "${m.terminaisAtivos} bash")
    }
    if (partes.isEmpty() && (m.conversasAtivas > 0 || m.aberta)) {
        partes.add("ativa")
    }
    return partes.joinToString(" · ")
}
