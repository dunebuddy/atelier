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
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import kotlinx.coroutines.launch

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
    Column {
        if (diff.trechos.isNotEmpty()) {
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 6.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextButton({ navegar(trecho - 1) }, enabled = trecho > 0) {
                    Icon(Icons.Outlined.ArrowUpward, null, Modifier.size(18.dp))
                    Text(" Anterior")
                }
                Text("${trecho + 1} / ${diff.trechos.size}", style = tipos.labelSmall)
                TextButton({ navegar(trecho + 1) }, enabled = trecho < diff.trechos.lastIndex) {
                    Text("Próxima ")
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
                                Modifier.width(28.dp),
                                color = tinta,
                                style = tipos.labelSmall,
                                textAlign = TextAlign.End,
                            )
                            Text(
                                if (sinal == '-') "−" else "$sinal",
                                Modifier.width(24.dp),
                                color = tinta,
                                style = tipos.bodySmall,
                                textAlign = TextAlign.Center,
                            )
                            Text(
                                linha.drop(1),
                                if (quebrar) Modifier
                                else Modifier.horizontalScroll(rememberScrollState()),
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
