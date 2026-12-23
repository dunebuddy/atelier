package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun DocumentoTab(
    sessao: Sessao,
    mesa: MesaResumo?,
    conversasDaMesa: List<ConversaResumo>,
    terminaisDaMesa: List<TerminalResumo>,
    visivel: Boolean,
    aoAbrirAba: (AbaMesa) -> Unit,
    aoAbrirConversa: (String) -> Unit,
    aoAbrirTerminal: (String?) -> Unit,
) {
    val repo = sessao.repo
    val documento by repo.documentoAtual.collectAsState()
    val carregando by repo.carregandoDocumento.collectAsState()
    val codigo = mesa?.documentoCodigo
    var notasAbertas by rememberSaveable(codigo) { mutableStateOf(true) }

    LaunchedEffect(visivel, codigo) {
        if (visivel && codigo != null && documento?.codigo != codigo && !carregando) {
            repo.carregarDocumento(codigo)
        }
    }

    if (codigo == null) {
        ResumoBancadaGeral(
            mesa = mesa,
            conversasDaMesa = conversasDaMesa,
            terminaisDaMesa = terminaisDaMesa,
            aoAbrirAba = aoAbrirAba,
            aoAbrirConversa = aoAbrirConversa,
            aoAbrirTerminal = aoAbrirTerminal,
        )
        return
    }

    val docAtual = documento?.takeIf { it.codigo.equals(codigo, ignoreCase = true) }

    if (docAtual == null && carregando) {
        Column(
            Modifier.fillMaxSize().padding(margem).testTag("aba_conteudo_documento"),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
            Spacer(Modifier.height(12.dp))
            Text("Carregando documento #$codigo…", color = cores.textSecondary, style = tipos.bodyMedium)
        }
        return
    }

    if (docAtual == null) {
        Column(
            Modifier.fillMaxSize().padding(margem).testTag("aba_conteudo_documento"),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(mesa.titulo, style = tipos.titleMedium)
            Spacer(Modifier.height(6.dp))
            Text(
                "Toque para carregar o documento #$codigo do PC.",
                color = cores.textSecondary,
                style = tipos.bodyMedium,
            )
            Spacer(Modifier.height(12.dp))
            OutlinedButton(
                onClick = { sessao.executar { carregarDocumento(codigo) } },
                modifier = Modifier.testTag("btn_carregar_documento"),
            ) {
                Icon(Icons.Outlined.Refresh, null, Modifier.size(18.dp))
                Spacer(Modifier.width(6.dp))
                Text("Carregar documento")
            }
        }
        return
    }

    LazyColumn(
        Modifier.fillMaxSize().testTag("aba_conteudo_documento"),
        contentPadding = PaddingValues(horizontal = margem, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        item(key = "cabecalho_doc") {
            Column(
                Modifier.fillMaxWidth()
                    .clip(formas.medium)
                    .background(cores.surfaceRaised)
                    .border(1.dp, cores.outline, formas.medium)
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        "#${docAtual.codigo}",
                        style = tipos.labelMedium,
                        color = cores.link,
                        fontWeight = FontWeight.SemiBold,
                    )
                    docAtual.tipoDoc?.takeIf { it.isNotBlank() }?.let { tipo ->
                        Text(
                            tipo,
                            Modifier.clip(CircleShape)
                                .background(cores.primary.copy(alpha = 0.14f))
                                .padding(horizontal = 9.dp, vertical = 3.dp),
                            style = tipos.labelSmall,
                            color = cores.primary,
                            maxLines = 1,
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    if (carregando) {
                        CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                    } else {
                        IconButton(
                            onClick = { sessao.executar { carregarDocumento(docAtual.codigo) } },
                            modifier = Modifier.size(32.dp).testTag("btn_atualizar_documento"),
                        ) {
                            Icon(
                                Icons.Outlined.Refresh,
                                "Atualizar documento",
                                Modifier.size(18.dp),
                                tint = cores.textSecondary,
                            )
                        }
                    }
                }
                Text(docAtual.titulo, style = tipos.headlineSmall)
                docAtual.atualizadoEm?.takeIf { it.isNotBlank() }?.let { quando ->
                    Text(
                        "Atualizado em $quando",
                        style = tipos.labelSmall,
                        color = cores.textSecondary,
                    )
                }
                if (docAtual.propriedades.isNotEmpty()) {
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        docAtual.propriedades
                            .filter { it.valor.isNotBlank() }
                            .forEach { prop ->
                                Row(
                                    Modifier.clip(CircleShape)
                                        .background(cores.surfaceInset)
                                        .border(1.dp, cores.outline, CircleShape)
                                        .padding(horizontal = 10.dp, vertical = 4.dp),
                                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text(
                                        "${prop.nome}:",
                                        style = tipos.labelSmall,
                                        color = cores.textSecondary,
                                        maxLines = 1,
                                    )
                                    Text(
                                        prop.valor,
                                        style = tipos.labelSmall,
                                        color = cores.textPrimary,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                    }
                }
            }
        }

        item(key = "corpo_doc") {
            if (docAtual.corpo.isBlank()) {
                Text(
                    "Este documento ainda não tem texto.",
                    color = cores.textSecondary,
                    style = tipos.bodyMedium,
                )
            } else {
                TextoMarkdown(docAtual.corpo)
            }
        }

        if (docAtual.notas.isNotEmpty()) {
            item(key = "cabecalho_notas") {
                HorizontalDivider(color = cores.outline)
                Spacer(Modifier.height(4.dp))
                Row(
                    Modifier.fillMaxWidth()
                        .clip(formas.small)
                        .clickable { notasAbertas = !notasAbertas }
                        .padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        if (notasAbertas) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                        null,
                        Modifier.size(20.dp),
                        tint = cores.textSecondary,
                    )
                    Spacer(Modifier.width(6.dp))
                    Text(
                        "NOTAS RECENTES · ${docAtual.notas.size}",
                        style = tipos.labelMedium,
                        color = cores.textSecondary,
                    )
                }
            }
            if (notasAbertas) {
                items(docAtual.notas) { nota ->
                    Column(
                        Modifier.fillMaxWidth()
                            .clip(formas.medium)
                            .background(cores.surfaceRaised)
                            .border(1.dp, cores.outline, formas.medium)
                            .padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Row(
                            Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text(
                                nota.autor.ifBlank { "Nota" },
                                style = tipos.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                            )
                            Text(
                                nota.criadoEm,
                                style = tipos.labelSmall,
                                color = cores.textSecondary,
                            )
                        }
                        Text(nota.texto, style = tipos.bodyMedium)
                    }
                }
            }
        }
    }
}

@Composable
private fun ResumoBancadaGeral(
    mesa: MesaResumo?,
    conversasDaMesa: List<ConversaResumo>,
    terminaisDaMesa: List<TerminalResumo>,
    aoAbrirAba: (AbaMesa) -> Unit,
    aoAbrirConversa: (String) -> Unit,
    aoAbrirTerminal: (String?) -> Unit,
) {
    val abas = mesa?.abas.orEmpty()
    LazyColumn(
        Modifier.fillMaxSize().testTag("aba_conteudo_documento"),
        contentPadding = PaddingValues(horizontal = margem, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        item {
            Column(
                Modifier.fillMaxWidth()
                    .clip(formas.medium)
                    .background(cores.surfaceRaised)
                    .border(1.dp, cores.outline, formas.medium)
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(mesa?.titulo ?: "Geral", style = tipos.headlineSmall)
                Text(
                    "Bancada geral do workspace, sem documento específico. Toque numa aba abaixo para ir direto ao chat ou terminal.",
                    style = tipos.bodyMedium,
                    color = cores.textSecondary,
                )
            }
        }
        if (abas.isNotEmpty()) {
            item { Secao("Abas abertas no PC", abas.size) }
            items(abas) { aba ->
                Linha(
                    icone = iconeDaAba(aba.tipo),
                    titulo = aba.titulo.ifBlank { rotuloTipoAba(aba.tipo) },
                    detalhe =
                        listOfNotNull(
                                rotuloTipoAba(aba.tipo),
                                if (aba.ativa) "ativa no PC" else null,
                            )
                            .joinToString(" · "),
                    destaque = aba.ativa,
                    fim = {
                        if (aba.tipo in ABAS_NAVEGAVEIS) {
                            Icon(Icons.Outlined.ChevronRight, null, tint = cores.textSecondary)
                        }
                    },
                ) {
                    aoAbrirAba(aba)
                }
            }
        }
        if (conversasDaMesa.isNotEmpty()) {
            item { Secao("Chats desta bancada", conversasDaMesa.size) }
            items(conversasDaMesa, key = { "doc_conv_${it.id}" }) { c ->
                Linha(
                    Icons.Outlined.ChatBubbleOutline,
                    c.titulo,
                    c.agente?.let(NomeAgente::formatar),
                    destaque = c.emAndamento,
                    fim = { Icon(Icons.Outlined.ChevronRight, null, tint = cores.textSecondary) },
                ) {
                    aoAbrirConversa(c.id)
                }
            }
        }
        if (terminaisDaMesa.isNotEmpty()) {
            item { Secao("Terminais ativos", terminaisDaMesa.size) }
            items(terminaisDaMesa, key = { "doc_term_${it.terminalId}" }) { t ->
                Linha(
                    Icons.Outlined.Terminal,
                    t.titulo,
                    t.cwdRelativo.ifBlank { null },
                    fim = { Icon(Icons.Outlined.ChevronRight, null, tint = cores.textSecondary) },
                ) {
                    aoAbrirTerminal(t.terminalId)
                }
            }
        }
    }
}

internal val ABAS_NAVEGAVEIS = setOf("conversa", "documento", "terminal", "arquivo")

internal fun iconeDaAba(tipo: String): ImageVector =
    when (tipo.lowercase()) {
        "documento" -> Icons.Outlined.Description
        "conversa" -> Icons.Outlined.ChatBubbleOutline
        "terminal" -> Icons.Outlined.Terminal
        "visao" -> Icons.Outlined.TableChart
        "mapa" -> Icons.Outlined.AccountTree
        "arquivo" -> Icons.AutoMirrored.Outlined.InsertDriveFile
        else -> Icons.Outlined.Tab
    }

internal fun rotuloTipoAba(tipo: String): String =
    when (tipo.lowercase()) {
        "documento" -> "Documento"
        "conversa" -> "Conversa"
        "terminal" -> "Terminal"
        "visao" -> "Visão"
        "mapa" -> "Mapa"
        "arquivo" -> "Arquivo"
        else -> "Aba"
    }
