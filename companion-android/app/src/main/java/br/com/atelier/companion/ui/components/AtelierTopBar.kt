package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun AtelierTopBar(
    conversa: ConversaResumo,
    estado: EstadoConexao,
    total: Int,
    menu: () -> Unit,
    preferencias: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.width(68.dp)) {
            IconButton(menu) {
                BadgedBox(
                    badge = {
                        if (total > 0)
                            Badge(containerColor = cores.primary, contentColor = cores.onPrimary) {
                                Text("$total")
                            }
                    }
                ) {
                    Icon(Icons.Outlined.Menu, "Abrir gaveta")
                }
            }
        }
        Column(Modifier.weight(1f), horizontalAlignment = Alignment.CenterHorizontally) {
            Text(
                conversa.titulo,
                style = tipos.titleLarge,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            Text(
                "Documento · #${conversa.id}",
                style = tipos.labelMedium,
                color = cores.textSecondary,
                textAlign = TextAlign.Center,
            )
        }
        AgentStatusPill(estado, preferencias)
    }
}
