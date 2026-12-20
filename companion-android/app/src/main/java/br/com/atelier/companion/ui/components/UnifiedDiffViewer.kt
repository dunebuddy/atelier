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
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import kotlinx.coroutines.launch

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun UnifiedDiffViewer(diff: DiffUnificado, quebrar: Boolean) {
    val lista = rememberLazyListState()
    val escopo = rememberCoroutineScope()
    var trecho by rememberSaveable(diff.caminho) { mutableIntStateOf(0) }
    val inicios = remember(diff) { diff.trechos.runningFold(0) { n, t -> n + t.linhas.size + 1 } }
    fun navegar(destino: Int) {
        if (destino !in diff.trechos.indices) return
        trecho = destino
        escopo.launch { lista.animateScrollToItem(inicios[destino]) }
    }
    Column(Modifier.testTag("unified_diff_viewer")) {
        if (diff.trechos.isNotEmpty()) {
            FlowRow(
                Modifier.fillMaxWidth().padding(horizontal = 6.dp, vertical = 2.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalArrangement = Arrangement.Center,
            ) {
                TextButton(
                    { navegar(trecho - 1) },
                    Modifier.testTag("btn_diff_anterior").semantics {
                        contentDescription =
                            "Trecho anterior, atual ${trecho + 1} de ${diff.trechos.size}"
                    },
                    enabled = trecho > 0,
                ) {
                    Icon(Icons.Outlined.ArrowUpward, null, Modifier.size(18.dp))
                    Text(" Anterior", maxLines = 1)
                }
                Text(
                    "${trecho + 1} / ${diff.trechos.size}",
                    Modifier.align(Alignment.CenterVertically).padding(horizontal = 8.dp),
                    style = tipos.labelSmall,
                    color = cores.textSecondary,
                )
                TextButton(
                    { navegar(trecho + 1) },
                    Modifier.testTag("btn_diff_proximo").semantics {
                        contentDescription =
                            "Próximo trecho, atual ${trecho + 1} de ${diff.trechos.size}"
                    },
                    enabled = trecho < diff.trechos.lastIndex,
                ) {
                    Text("Próxima ", maxLines = 1)
                    Icon(Icons.Outlined.ArrowDownward, null, Modifier.size(18.dp))
                }
            }
        }
        LazyColumn(
            Modifier.fillMaxSize(),
            state = lista,
            contentPadding = PaddingValues(bottom = 80.dp),
        ) {
            diff.trechos.forEach { t ->
                val antigas = t.linhas.count { it.firstOrNull() != '+' }
                val novas = t.linhas.count { it.firstOrNull() != '-' }
                item {
                    Text(
                        "@@ -${t.inicioAntigo},$antigas +${t.inicioNovo},$novas @@",
                        Modifier.fillMaxWidth().background(cores.info).padding(12.dp),
                        style = tipos.labelSmall,
                        color = cores.sobreInfo,
                    )
                }
                var antiga = t.inicioAntigo
                var nova = t.inicioNovo
                t.linhas.forEach { linha ->
                    val sinal = linha.firstOrNull() ?: ' '
                    val numero = if (sinal == '-') antiga else nova
                    if (sinal != '+') antiga++
                    if (sinal != '-') nova++
                    item {
                        val (fundo, tinta) =
                            when (sinal) {
                                '+' -> cores.sucesso to cores.sobreSucesso
                                '-' -> cores.erro to cores.sobreErro
                                else -> cores.code to cores.textPrimary
                            }
                        Row(
                            Modifier.fillMaxWidth()
                                .background(fundo)
                                .padding(vertical = 4.dp, horizontal = 8.dp)
                        ) {
                            Text(
                                "$numero",
                                Modifier.widthIn(min = 32.dp).padding(end = 4.dp),
                                color = tinta,
                                style = tipos.labelSmall,
                                textAlign = TextAlign.End,
                                maxLines = 1,
                            )
                            Text(
                                if (sinal == '-') "−" else "$sinal",
                                Modifier.widthIn(min = 20.dp).padding(end = 4.dp),
                                color = tinta,
                                style = tipos.bodySmall,
                                textAlign = TextAlign.Center,
                                maxLines = 1,
                            )
                            Text(
                                linha.drop(1),
                                if (quebrar) Modifier.weight(1f)
                                else Modifier.weight(1f).horizontalScroll(rememberScrollState()),
                                color = tinta,
                                style = tipos.bodySmall,
                                softWrap = quebrar,
                            )
                        }
                    }
                }
            }
        }
    }
}
