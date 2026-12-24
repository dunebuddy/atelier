package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Assignment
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
import br.com.atelier.companion.ui.components.*

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FolhaAtencao(
    sessao: Sessao, fechar: () -> Unit, abrirSwarm: (String) -> Unit,
    irParaConversa: (PendenciaAtencao) -> Unit,
) {
    val repo = sessao.repo
    val pendencias by repo.pendencias.collectAsState()
    val conversas by repo.conversas.collectAsState()
    val permissao by repo.permissao.collectAsState()
    val pergunta by repo.pergunta.collectAsState()
    val modo by sessao.modo.collectAsState()
    val leitura by repo.somenteLeitura.collectAsState()
    var tinhaPendencias by rememberSaveable { mutableStateOf(pendencias.isNotEmpty()) }
    LaunchedEffect(pendencias.size) {
        if (tinhaPendencias && pendencias.isEmpty()) fechar()
        tinhaPendencias = pendencias.isNotEmpty()
    }
    ModalBottomSheet(onDismissRequest = fechar, containerColor = cores.surface,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        LazyColumn(Modifier.fillMaxWidth().testTag("folha_atencao"), contentPadding = PaddingValues(margem),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            item { Text("Atenção", style = tipos.titleLarge) }
            if (pendencias.isEmpty()) item { Text("Tudo em dia.", color = cores.textSecondary) }
            items(pendencias) { p ->
                val conversa = conversas.find { it.id == p.destino }
                val cap = conversa?.capacidades
                val autorizacao = p.permissao ?: permissao.takeIf { it.conversa == p.destino }
                val questao = p.pergunta ?: pergunta.takeIf { it.conversa == p.destino }
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(p.titulo, style = tipos.titleMedium)
                    val origem = listOfNotNull(p.escopoNome, conversa?.titulo, p.agente).joinToString(" · ")
                    if (origem.isNotBlank()) Text(origem, style = tipos.labelMedium, color = cores.textSecondary)
                    when {
                        p.tipo == TipoPendencia.AJUDA -> Text("Swarm", color = cores.textSecondary)
                        p.tipo == TipoPendencia.PERMISSAO && autorizacao != null ->
                            PermissionCard(autorizacao, !leitura && cap?.permissao == true,
                                { assinatura -> sessao.executar { aprovarPermissao(autorizacao, assinatura) } },
                                { sessao.executar { recusarPermissao(autorizacao) } },
                                previa = modo == Sessao.Modo.PREVIA)
                        p.tipo == TipoPendencia.PERGUNTA && questao != null ->
                            QuestionCard(questao, cap?.takeUnless { leitura } ?: CapacidadesConversa(responder = false)) {
                                sessao.executar { responderPergunta(questao, it) }
                            }
                        else -> Text("Detalhes disponíveis no PC.", color = cores.textSecondary)
                    }
                    TextButton({
                        if (p.tipo == TipoPendencia.AJUDA) abrirSwarm(p.destino) else irParaConversa(p)
                    }) { Text("Ir para a conversa") }
                }
            }
        }
    }
}

@Composable
fun BotaoFerramentas(sessao: Sessao, conversa: ConversaResumo, atencao: () -> Unit, abrir: (String) -> Unit) {
    val repo = sessao.repo
    val plano by repo.plano.collectAsState()
    val tarefas by repo.tarefas.collectAsState()
    val arquivos by repo.alterados.collectAsState()
    val temPlano = conversa.temPlano || plano.isNotEmpty() || tarefas.isNotEmpty()
    if (!temPlano && arquivos.isEmpty() && !conversa.temPastaTrabalho) return
    var aberta by rememberSaveable { mutableStateOf(false) }
    TextButton({ aberta = true }, Modifier.testTag("btn_ferramentas"), contentPadding = PaddingValues(6.dp)) {
        Icon(Icons.AutoMirrored.Outlined.Assignment, "Esta conversa", Modifier.size(18.dp))
        val resumo = listOfNotNull(
            if (plano.isNotEmpty()) "${plano.count { it.concluido }}/${plano.size}" else null,
            if (arquivos.isNotEmpty()) "±${arquivos.size}" else null,
        ).joinToString(" · ")
        if (resumo.isNotEmpty()) Text(resumo, Modifier.padding(start = 4.dp), style = tipos.labelMedium)
    }
    if (aberta) FolhaConversa(sessao, conversa, temPlano, atencao, abrir) { aberta = false }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun FolhaConversa(
    sessao: Sessao, conversa: ConversaResumo, temPlano: Boolean, atencao: () -> Unit,
    abrir: (String) -> Unit, fechar: () -> Unit,
) {
    val alterados by sessao.repo.alterados.collectAsState()
    var secao by rememberSaveable {
        mutableStateOf(when {
            temPlano -> "Plano"
            alterados.isNotEmpty() -> "Alterados"
            else -> "Pasta"
        })
    }
    ModalBottomSheet(onDismissRequest = fechar, containerColor = cores.surface,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Box(Modifier.fillMaxWidth().fillMaxHeight(.9f)) {
            Column {
                Text("Esta conversa", Modifier.padding(horizontal = margem), style = tipos.titleLarge)
                Row(Modifier.padding(horizontal = margem).horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    listOf("Plano", "Alterados", "Pasta").forEach { nome ->
                        FilterChip(secao == nome, { secao = nome }, { Text(nome) })
                    }
                }
                if (secao == "Plano") TarefasTab(sessao.repo, conversa) { fechar(); atencao() }
                else ArquivosTab(sessao, conversa, true, secao == "Alterados", { caminho ->
                    fechar()
                    abrir(caminho)
                }, fechar)
            }
        }
    }
}
