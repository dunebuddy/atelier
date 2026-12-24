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
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.automirrored.outlined.ArrowBack

@Composable
fun PontoConexao(online: Boolean) {
    Box(Modifier.size(8.dp).background(if (online) cores.sobreSucesso else cores.textSecondary, CircleShape))
}

@Composable
fun AtelierTopBar(
    titulo: String,
    workspace: String,
    pc: String,
    online: Boolean,
    total: Int,
    voltar: Boolean,
    navegar: () -> Unit,
    atencao: () -> Unit,
    acoes: List<Pair<String, () -> Unit>>,
) {
    var menu by remember(titulo) { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().height(56.dp).background(cores.frame).padding(horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(navegar, Modifier.testTag(if (voltar) "btn_voltar_topo" else "btn_abrir_gaveta")) {
            if (voltar) Icon(Icons.AutoMirrored.Outlined.ArrowBack, "Voltar")
            else Icon(Icons.Outlined.Menu, "Abrir gaveta")
        }
        Column(Modifier.weight(1f)) {
            Text(titulo, Modifier.testTag("titulo_conversa_topo"), style = tipos.titleMedium,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                Text(workspace, Modifier.weight(1f, fill = false), style = tipos.labelMedium,
                    color = cores.textSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text("·", color = cores.textSecondary, style = tipos.labelMedium)
                PontoConexao(online)
                Text(pc, Modifier.widthIn(max = 104.dp), style = tipos.labelMedium,
                    color = cores.textSecondary, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        IconButton(atencao, Modifier.testTag("btn_atencao")) {
            BadgedBox(badge = {
                if (total > 0) Badge(containerColor = cores.atencao, contentColor = cores.sobreAtencao) {
                    Text("$total")
                }
            }) {
                Icon(Icons.Outlined.Notifications, "Atenção, $total pendências",
                    tint = if (total > 0) cores.textPrimary else cores.textSecondary)
            }
        }
        Box {
            IconButton({ menu = true }, Modifier.testTag("btn_acoes")) {
                Icon(Icons.Outlined.MoreVert, "Mais ações")
            }
            DropdownMenu(menu, { menu = false }) {
                acoes.forEach { (nome, acao) ->
                    DropdownMenuItem(text = { Text(nome) }, onClick = { menu = false; acao() })
                }
            }
        }
    }
}
