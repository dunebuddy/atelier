package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TransferProgress(carga: TransferenciaP0, cancelar: () -> Unit, chat: () -> Unit) {
    Column(
        Modifier.fillMaxWidth()
            .padding(vertical = 12.dp)
            .background(cores.surfaceInset, formas.medium)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text("${carga.caminho} · 38 MB", style = tipos.titleMedium)
        when {
            carga.cancelada -> Text("Transferência cancelada", color = cores.textSecondary)
            carga.progresso >= 1f -> Text("Download simulado concluído", color = cores.sobreSucesso)
            else -> {
                LinearProgressIndicator({ carga.progresso }, Modifier.fillMaxWidth())
                Text(
                    "Recebendo do Arch · ${(carga.progresso * 100).toInt()}%",
                    style = tipos.labelMedium,
                )
                FlowRow(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    TextButton(cancelar) { Text("Cancelar") }
                    TextButton(chat) { Text("Continuar no chat") }
                }
            }
        }
    }
}
