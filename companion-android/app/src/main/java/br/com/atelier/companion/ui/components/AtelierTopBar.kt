package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun AtelierTopBar(
    conversa: ConversaResumo?,
    estado: EstadoConexao,
    total: Int,
    menu: () -> Unit,
    preferencias: () -> Unit,
    carregando: Boolean = false,
    mesaAtual: MesaResumo? = null,
) {
    val descMenu =
        when (total) {
            0 -> "Abrir gaveta"
            1 -> "Abrir gaveta, 1 pendência"
            else -> "Abrir gaveta, $total pendências"
        }
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Box(Modifier.widthIn(min = 48.dp)) {
            IconButton(menu, Modifier.testTag("btn_abrir_gaveta")) {
                BadgedBox(
                    badge = {
                        if (total > 0)
                            Badge(containerColor = cores.primary, contentColor = cores.onPrimary) {
                                Text("$total")
                            }
                    }
                ) {
                    Icon(Icons.Outlined.Menu, descMenu)
                }
            }
        }
        Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                mesaAtual?.titulo ?: conversa?.titulo ?: "Atelier",
                Modifier.testTag("titulo_conversa_topo"),
                style = tipos.titleLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                when {
                    mesaAtual != null && mesaAtual.documentoCodigo != null ->
                        "${mesaAtual.documentoTipo ?: "Documento"} · #${mesaAtual.documentoCodigo}"
                    mesaAtual != null ->
                        if (mesaAtual.chave == "geral") "Bancada Geral" else "Bancada"
                    conversa != null -> "Documento · #${conversa.id}"
                    carregando -> "Carregando conversas…"
                    else -> "Sem conversas"
                },
                style = tipos.labelMedium,
                color = cores.textSecondary,
                textAlign = TextAlign.Center,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        AgentStatusPill(estado, preferencias)
    }
}
