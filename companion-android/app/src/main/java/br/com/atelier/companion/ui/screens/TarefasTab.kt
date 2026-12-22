package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*
import java.time.Instant
import kotlinx.coroutines.delay

private const val HISTORICO_INICIAL = 5

/** Chave estável de uma linha (o desktop manda sem id; título + início bastam). */
private fun chaveDe(t: TarefaOrquestrador) = "${t.ehEsperaDeFora}|${t.titulo}|${t.inicioEm}"

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TarefasTab(
    repo: CompanionRepository,
    conversa: ConversaResumo,
    atender: (PendenciaAtencao) -> Unit,
) {
    val plano by repo.plano.collectAsState()
    val tarefas by repo.tarefas.collectAsState()
    val pendencias by repo.pendencias.collectAsState()
    val minhas = pendencias.filter { it.destino == conversa.id }
    if (plano.isEmpty() && tarefas.isEmpty() && minhas.isEmpty()) {
        Text(
            "Nenhum plano ou tarefa nesta conversa.",
            Modifier.padding(margem).testTag("aba_conteudo_tarefas"),
            color = cores.textSecondary,
        )
        return
    }
    val feitas = plano.count { it.concluido }
    val esperasAbertas = tarefas.filter { it.ehEsperaDeFora && !it.concluida }
    val equipeAtiva = tarefas.filter { !it.ehEsperaDeFora && !it.concluida }
    val historico = tarefas.filter { it.concluida }

    // o tempo passado anda sozinho, a cada 30 s, enquanto houver algo aberto
    var agora by remember { mutableStateOf(Instant.now()) }
    val algoAberto = esperasAbertas.isNotEmpty() || equipeAtiva.isNotEmpty()
    LaunchedEffect(algoAberto) {
        if (!algoAberto) return@LaunchedEffect
        while (true) {
            agora = Instant.now()
            delay(30_000)
        }
    }

    var abertos by remember { mutableStateOf(emptySet<String>()) }
    fun alternar(t: TarefaOrquestrador) {
        val k = chaveDe(t)
        abertos = if (k in abertos) abertos - k else abertos + k
    }
    var historicoAberto by rememberSaveable { mutableStateOf(false) }
    var historicoTodo by rememberSaveable { mutableStateOf(false) }

    LazyColumn(
        Modifier.fillMaxSize().testTag("aba_conteudo_tarefas"),
        contentPadding = PaddingValues(margem, 24.dp),
    ) {
        item {
            ResumoGeral(
                plano = plano,
                feitas = feitas,
                trabalhando = equipeAtiva.count { it.estado == "rodando" },
                naFila = equipeAtiva.count { it.estado == "fila" },
                // as permissões pedidas também chegam como pendência: não conta duas vezes
                esperandoVoce = maxOf(equipeAtiva.count { it.estado == "esperando" }, minhas.size),
                esperasAbertas = esperasAbertas,
            )
        }
        if (minhas.isNotEmpty()) {
            item { Secao("Precisa de você", minhas.size) }
            items(minhas) { p ->
                Linha(
                    if (p.tipo == TipoPendencia.PERMISSAO) Icons.Outlined.Shield
                    else Icons.AutoMirrored.Outlined.HelpOutline,
                    p.titulo,
                    destaque = true,
                    fim = { Icon(Icons.Outlined.ChevronRight, null) },
                ) {
                    atender(p)
                }
            }
        }
        if (esperasAbertas.isNotEmpty()) {
            item { Secao("Aguardando de fora", esperasAbertas.size) }
            items(esperasAbertas) { e ->
                Spacer(Modifier.height(8.dp))
                CartaoEsperaDeFora(e, agora)
            }
        }
        if (equipeAtiva.isNotEmpty() || esperasAbertas.isEmpty()) {
            item { Secao("Equipe em ação", equipeAtiva.size.takeIf { it > 0 }) }
        }
        if (equipeAtiva.isEmpty() && esperasAbertas.isEmpty())
            item {
                Text(
                    "Nenhum agente trabalhando agora.",
                    style = tipos.bodyMedium,
                    color = cores.textSecondary,
                )
            }
        items(equipeAtiva) { t ->
            Spacer(Modifier.height(8.dp))
            CartaoDoAgente(t, agora, chaveDe(t) in abertos) { alternar(t) }
        }
        if (plano.isNotEmpty()) {
            item { Secao("Plano") }
            item { CartaoDoPlano(plano, tarefas) }
        }
        if (historico.isNotEmpty()) {
            item {
                Spacer(Modifier.height(10.dp))
                Linha(
                    if (historicoAberto) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                    "HISTÓRICO · ${historico.size}",
                ) {
                    historicoAberto = !historicoAberto
                }
            }
            if (historicoAberto) {
                val visiveis = if (historicoTodo) historico else historico.take(HISTORICO_INICIAL)
                items(visiveis) { t ->
                    ItemDoHistorico(t, chaveDe(t) in abertos) { alternar(t) }
                }
                if (historico.size > HISTORICO_INICIAL)
                    item {
                        TextButton({ historicoTodo = !historicoTodo }) {
                            Text(
                                if (historicoTodo) "Mostrar menos"
                                else "Mostrar mais ${historico.size - HISTORICO_INICIAL}",
                            )
                        }
                    }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Resumo do topo
// ---------------------------------------------------------------------------------------------

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ResumoGeral(
    plano: List<PlanoItem>,
    feitas: Int,
    trabalhando: Int,
    naFila: Int,
    esperandoVoce: Int,
    esperasAbertas: List<TarefaOrquestrador>,
) {
    val nada =
        trabalhando == 0 && naFila == 0 && esperandoVoce == 0 && esperasAbertas.isEmpty()
    val planoAndando = plano.any { it.atual }
    val aguardando =
        if (esperasAbertas.all { it.vigiado }) "aguardando CI" else "aguardando de fora"
    Column(
        Modifier.fillMaxWidth()
            .clip(formas.medium)
            .background(cores.surfaceRaised)
            .border(1.dp, cores.outline, formas.medium)
            .padding(16.dp)
            .testTag("resumo_tarefas"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (plano.isNotEmpty()) {
            Text("$feitas de ${plano.size} etapas concluídas", style = tipos.titleLarge)
            LinearProgressIndicator(
                { feitas.toFloat() / plano.size },
                Modifier.fillMaxWidth().height(6.dp).clip(CircleShape),
                trackColor = cores.outlineStrong,
                gapSize = 0.dp,
                drawStopIndicator = {},
            )
        }
        if (nada && !planoAndando) {
            Text(
                "Nenhuma atividade em andamento",
                style = tipos.labelMedium,
                color = cores.textSecondary,
            )
        } else if (!nada) {
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (esperandoVoce > 0)
                    Pilula("$esperandoVoce esperando você", cores.sobreAtencao) {
                        Icon(Icons.Outlined.WarningAmber, null, Modifier.size(14.dp), tint = it)
                    }
                if (trabalhando > 0)
                    Pilula("$trabalhando trabalhando", cores.link) { PontinhosPulsando(cor = it) }
                if (esperasAbertas.isNotEmpty())
                    Pilula("${esperasAbertas.size} $aguardando", cores.sobreInfo) {
                        Icon(Icons.Outlined.HourglassTop, null, Modifier.size(14.dp), tint = it)
                    }
                if (naFila > 0)
                    Pilula("$naFila na fila", cores.textSecondary) {
                        Icon(Icons.Outlined.Schedule, null, Modifier.size(14.dp), tint = it)
                    }
            }
        }
    }
}

@Composable
private fun Pilula(texto: String, cor: Color, marca: @Composable (Color) -> Unit) {
    Row(
        Modifier.clip(CircleShape).background(cor.copy(alpha = 0.14f)).padding(horizontal = 10.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        marca(cor)
        Text(texto, style = tipos.labelMedium, color = cor, maxLines = 1)
    }
}

// ---------------------------------------------------------------------------------------------
// Aguardando de fora (CI etc.)
// ---------------------------------------------------------------------------------------------

/** Cartão elevado com a barra lateral de [barra] (3,5 dp), como o `orq-trab` do desktop. */
@Composable
private fun CartaoComBarra(
    barra: androidx.compose.ui.graphics.Brush,
    modifier: Modifier = Modifier,
    conteudo: @Composable ColumnScope.() -> Unit,
) {
    Column(
        modifier.fillMaxWidth()
            .clip(formas.medium)
            .background(cores.surfaceRaised)
            .border(1.dp, cores.outline, formas.medium)
            .drawBehind { drawRect(brush = barra, size = Size(3.5.dp.toPx(), size.height)) }
            .padding(start = 3.5.dp),
        content = conteudo,
    )
}

@Composable
private fun CartaoEsperaDeFora(e: TarefaOrquestrador, agora: Instant) {
    val uri = LocalUriHandler.current
    val link = FormatoTarefa.linkSeguro(e.link)
    val cor = if (e.vigiado) cores.link else cores.sobreInfo
    CartaoComBarra(androidx.compose.ui.graphics.SolidColor(cor)) {
        Column(Modifier.padding(start = 12.dp, end = 6.dp, top = 12.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(Icons.Outlined.HourglassTop, null, Modifier.size(18.dp), tint = cor)
                Text(
                    e.titulo,
                    Modifier.weight(1f),
                    style = tipos.titleSmall.copy(fontWeight = FontWeight.Bold),
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                if (link != null)
                    IconButton({ runCatching { uri.openUri(link) } }, Modifier.size(36.dp)) {
                        Icon(
                            Icons.AutoMirrored.Outlined.OpenInNew,
                            "Abrir o link de ${e.titulo}",
                            Modifier.size(18.dp),
                            tint = cores.link,
                        )
                    }
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                PontinhosPulsando(cor = cor)
                Text(
                    FormatoTarefa.textoDoVigia(e.vigiado, e.agora),
                    style = tipos.labelMedium,
                    color = cor,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            val rel = FormatoTarefa.tempoRelativo(e.inicioEm, agora)
            val hora = FormatoTarefa.hora(e.inicioEm)
            val tempo = listOf(rel, if (hora.isNotEmpty()) "desde $hora" else "").filter { it.isNotEmpty() }
            if (tempo.isNotEmpty())
                Text(tempo.joinToString(" · "), style = tipos.labelMedium, color = cores.textSecondary)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Equipe em ação
// ---------------------------------------------------------------------------------------------

@Composable
private fun EmblemaDoEstado(t: TarefaOrquestrador) {
    when (t.estado) {
        "rodando" -> Pilula("Trabalhando", cores.link) { PontinhosPulsando(cor = it) }
        "esperando" ->
            Pilula("Esperando você", cores.sobreAtencao) {
                Icon(Icons.Outlined.PanTool, null, Modifier.size(14.dp), tint = it)
            }
        "fila" ->
            Pilula(FormatoTarefa.rotuloDoEstado("fila", t.motivoFila), cores.textSecondary) {
                Icon(Icons.Outlined.Schedule, null, Modifier.size(14.dp), tint = it)
            }
        else -> Pilula(FormatoTarefa.rotuloDoEstado(t.estado).ifEmpty { "Em andamento" }, cores.textSecondary) {}
    }
}

@Composable
private fun CartaoDoAgente(
    t: TarefaOrquestrador,
    agora: Instant,
    expandido: Boolean,
    aoTocar: () -> Unit,
) {
    val esforco = FormatoTarefa.nomeDoEsforco(t.esforco)
    CartaoComBarra(
        barraDoAgente(t.agente, cores.outlineStrong),
        Modifier.clickable(onClick = aoTocar).testTag("cartao_agente"),
    ) {
        Column(Modifier.padding(start = 12.dp, end = 12.dp, top = 12.dp, bottom = 12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                IconeAgente(t.agente, tamanho = 20.dp)
                Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        t.responsavel,
                        Modifier.weight(1f, fill = false),
                        style = tipos.titleSmall.copy(fontWeight = FontWeight.Bold),
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (esforco.isNotEmpty())
                        Text(" · $esforco", style = tipos.labelMedium, color = cores.textSecondary, maxLines = 1)
                }
                EmblemaDoEstado(t)
            }
            Text(
                t.titulo,
                style = tipos.bodyLarge,
                maxLines = if (expandido) Int.MAX_VALUE else 2,
                overflow = TextOverflow.Ellipsis,
            )
            val pede = t.estado == "esperando" && !t.agora.isNullOrBlank()
            val fazendo = t.estado == "rodando" && !t.agora.isNullOrBlank()
            if (pede)
                Text(t.agora!!, style = tipos.labelMedium, color = cores.sobreAtencao, maxLines = 2, overflow = TextOverflow.Ellipsis)
            if (fazendo)
                Text(
                    "Agora: ${t.agora}",
                    style = tipos.labelMedium.copy(fontFamily = FontFamily.Monospace),
                    color = cores.textSecondary,
                    maxLines = if (expandido) Int.MAX_VALUE else 2,
                    overflow = TextOverflow.Ellipsis,
                )
            val rel = FormatoTarefa.tempoRelativo(t.inicioEm, agora)
            if (rel.isNotEmpty())
                Text(rel, style = tipos.labelSmall, color = cores.textSecondary)
            if (expandido) {
                val partes =
                    listOf(
                        FormatoTarefa.detalheDoEsforco(null, t.esforco),
                        FormatoTarefa.duracao(t.inicioEm, null, agora).takeIf { it.isNotEmpty() }
                            ?.let { "Duração: $it" }.orEmpty(),
                        t.detalhe.orEmpty(),
                    ).filter { it.isNotEmpty() }
                if (partes.isNotEmpty()) {
                    HorizontalDivider(color = cores.outline)
                    partes.forEach { Text(it, style = tipos.labelMedium, color = cores.textSecondary) }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Plano
// ---------------------------------------------------------------------------------------------

@Composable
private fun CartaoDoPlano(plano: List<PlanoItem>, tarefas: List<TarefaOrquestrador>) {
    Column(
        Modifier.fillMaxWidth()
            .clip(formas.medium)
            .background(cores.surfaceRaised)
            .border(1.dp, cores.outline, formas.medium),
    ) {
        plano.forEachIndexed { i, etapa ->
            if (i > 0) HorizontalDivider(color = cores.outline.copy(alpha = 0.6f), modifier = Modifier.padding(horizontal = 14.dp))
            // quem faz (ou fez) a etapa: a tarefa de mesmo título, sem ligar para maiúsculas
            val t = tarefas.firstOrNull { !it.ehEsperaDeFora && it.titulo.trim().equals(etapa.titulo.trim(), ignoreCase = true) }
            EtapaDoPlano(i + 1, etapa, t)
        }
    }
}

@Composable
private fun EtapaDoPlano(numero: Int, etapa: PlanoItem, t: TarefaOrquestrador?) {
    val atual = etapa.atual && !etapa.concluido
    Row(
        Modifier.fillMaxWidth()
            .background(if (atual) cores.surfaceInset else Color.Transparent)
            .padding(horizontal = 14.dp, vertical = 11.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(Modifier.size(22.dp), Alignment.Center) {
            when {
                etapa.concluido ->
                    Icon(Icons.Outlined.CheckCircle, "Concluída", Modifier.size(20.dp), tint = cores.sobreSucesso)
                atual && t?.agente != null -> IconeAgente(t.agente, tamanho = 18.dp)
                atual -> Icon(Icons.Outlined.PlayCircleOutline, "Em andamento", Modifier.size(20.dp), tint = cores.link)
                else ->
                    Box(
                        Modifier.size(20.dp).border(1.dp, cores.outlineStrong, CircleShape),
                        Alignment.Center,
                    ) {
                        Text(numero.toString(), style = tipos.labelSmall, color = cores.textSecondary)
                    }
            }
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                etapa.titulo,
                style = if (atual) tipos.bodyLarge.copy(fontWeight = FontWeight.Bold) else tipos.bodyLarge,
                color =
                    when {
                        etapa.concluido -> cores.textPrimary.copy(alpha = 0.75f)
                        atual -> cores.textPrimary
                        else -> cores.textSecondary
                    },
            )
            when {
                etapa.concluido ->
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        if (t != null) {
                            IconeAgente(t.agente, tamanho = 14.dp)
                            Text(t.responsavel, style = tipos.labelMedium, color = cores.textSecondary)
                            Text("·", style = tipos.labelMedium, color = cores.textSecondary)
                        }
                        Text("Concluída", style = tipos.labelMedium, color = cores.sobreSucesso)
                    }
                atual ->
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        PontinhosPulsando(cor = cores.link)
                        val rodando = t?.takeIf { it.estado == "rodando" }
                        Text(
                            when {
                                rodando == null -> "Em andamento"
                                !rodando.agora.isNullOrBlank() -> "${rodando.responsavel} · Agora: ${rodando.agora}"
                                else -> "${rodando.responsavel} · Trabalhando"
                            },
                            Modifier.weight(1f, fill = false),
                            style = tipos.labelMedium,
                            color = cores.link,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                else -> Text("Aguardando", style = tipos.labelMedium, color = cores.textSecondary)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Histórico
// ---------------------------------------------------------------------------------------------

@Composable
private fun ItemDoHistorico(t: TarefaOrquestrador, expandido: Boolean, aoTocar: () -> Unit) {
    val tom = FormatoTarefa.tomDoFim(t.estado)
    val corDoFim =
        when (tom) {
            FormatoTarefa.Tom.BOM -> cores.sobreSucesso
            FormatoTarefa.Tom.RUIM -> cores.sobreErro
            FormatoTarefa.Tom.NEUTRO -> cores.textSecondary
        }
    val duracao = if (t.fimEm != null) FormatoTarefa.duracao(t.inicioEm, t.fimEm) else ""
    val link = FormatoTarefa.linkSeguro(t.link)
    val uri = LocalUriHandler.current
    Row(
        Modifier.fillMaxWidth()
            .clip(formas.small)
            .clickable(onClick = aoTocar)
            .padding(vertical = 9.dp, horizontal = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Box(Modifier.size(22.dp), Alignment.Center) {
            if (t.ehEsperaDeFora)
                Icon(Icons.Outlined.HourglassBottom, null, Modifier.size(18.dp), tint = cores.textSecondary)
            else IconeAgente(t.agente, tamanho = 18.dp)
        }
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    t.responsavel,
                    Modifier.weight(1f, fill = false),
                    style = tipos.labelLarge.copy(fontWeight = FontWeight.Bold),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    FormatoTarefa.rotuloDoFim(t.estado, t.ehEsperaDeFora),
                    style = tipos.labelMedium,
                    color = corDoFim,
                    maxLines = 1,
                )
                if (duracao.isNotEmpty())
                    Text("· $duracao", style = tipos.labelMedium, color = cores.textSecondary, maxLines = 1)
            }
            Text(
                t.titulo,
                style = tipos.bodyMedium,
                maxLines = if (expandido) Int.MAX_VALUE else 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (expandido) {
                if (!t.detalhe.isNullOrBlank())
                    Text(t.detalhe, style = tipos.labelMedium, color = cores.textSecondary)
                if (link != null)
                    TextButton({ runCatching { uri.openUri(link) } }, contentPadding = PaddingValues(0.dp)) {
                        Icon(Icons.AutoMirrored.Outlined.OpenInNew, null, Modifier.size(14.dp))
                        Text("Abrir link", Modifier.padding(start = 4.dp), style = tipos.labelMedium)
                    }
            }
        }
    }
}
