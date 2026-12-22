package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.HelpOutline
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun TarefasTab(
    repo: CompanionRepository,
    conversa: ConversaResumo,
    atender: (PendenciaAtencao) -> Unit,
) {
    val plano by repo.plano.collectAsState()
    val tarefas by repo.tarefas.collectAsState()
    val pendencias by repo.pendencias.collectAsState()
    val feitas = plano.count { it.concluido }
    val minhas = pendencias.filter { it.destino == conversa.id }
    var expandido by rememberSaveable { mutableStateOf(false) }
    val ativas = tarefas.filterNot { it.concluida }
    val concluidas = tarefas.filter { it.concluida }
    if (plano.isEmpty() && tarefas.isEmpty() && minhas.isEmpty()) {
        Text(
            "Nenhum plano ou tarefa nesta conversa.",
            Modifier.padding(margem).testTag("aba_conteudo_tarefas"),
            color = cores.textSecondary,
        )
        return
    }
    LazyColumn(
        Modifier.fillMaxSize().testTag("aba_conteudo_tarefas"),
        contentPadding = PaddingValues(margem, 24.dp),
    ) {
        if (plano.isNotEmpty())
            item {
                Text("$feitas de ${plano.size} etapas concluídas", style = tipos.headlineSmall)
                Spacer(Modifier.height(14.dp))
                LinearProgressIndicator(
                    { feitas.toFloat() / plano.size },
                    Modifier.fillMaxWidth(),
                    trackColor = cores.outlineStrong,
                )
            }
        item {
            Secao("Precisa de você", minhas.size)
            if (minhas.isEmpty()) Text("Tudo resolvido por aqui.", color = cores.sobreSucesso)
        }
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
        item { Secao("Em execução", ativas.size) }
        if (ativas.isEmpty())
            item { Text("Nada em execução no momento.", color = cores.textSecondary) }
        items(ativas) { tarefa ->
            Row(Modifier.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                if (tarefa.esperaExterna)
                    Icon(
                        Icons.Outlined.Schedule,
                        "Espera externa",
                        Modifier.padding(end = 12.dp).size(18.dp),
                        tint = cores.sobreInfo,
                    )
                Column {
                    Text(tarefa.titulo, style = tipos.titleMedium)
                    Text(
                        tarefa.responsavel +
                            if (tarefa.esperaExterna) " · Aguardando fonte externa"
                            else " · Em andamento",
                        style = tipos.labelMedium,
                        color = if (tarefa.esperaExterna) cores.sobreInfo else cores.textSecondary,
                    )
                }
            }
        }
        if (plano.isNotEmpty()) item { Secao("Plano") }
        items(plano) { etapa ->
            Row(Modifier.padding(vertical = 9.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    when {
                        etapa.concluido -> Icons.Outlined.Check
                        etapa.atual -> Icons.Outlined.Circle
                        else -> Icons.Outlined.RadioButtonUnchecked
                    },
                    if (etapa.concluido) "Concluída" else if (etapa.atual) "Atual" else "Pendente",
                    Modifier.size(18.dp),
                    tint =
                        if (etapa.concluido) cores.sobreSucesso
                        else if (etapa.atual) cores.link else cores.textSecondary,
                )
                Text(
                    etapa.titulo,
                    Modifier.padding(start = 12.dp),
                    style = if (etapa.atual) tipos.titleMedium else tipos.bodyLarge,
                )
            }
        }
        if (concluidas.isNotEmpty())
            item {
                HorizontalDivider(Modifier.padding(top = 14.dp))
                Linha(
                    if (expandido) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                    "CONCLUÍDAS · ${concluidas.size}",
                ) {
                    expandido = !expandido
                }
            }
        if (expandido)
            items(concluidas) {
                Text(it.titulo, Modifier.padding(vertical = 8.dp))
            }
    }
}
