package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun AgentStatusPill(estado: EstadoConexao, abrir: () -> Unit) {
    val situacao = if (estado.reconectando) "reconectando" else "conectado"
    Box(
        Modifier.heightIn(min = 48.dp)
            .widthIn(max = 128.dp)
            .clip(formas.large)
            .testTag("pill_conexao")
            .semantics(mergeDescendants = true) {
                contentDescription =
                    "Conexão com ${estado.mandatario.nome}, $situacao via ${estado.mandatario.rota}. Abrir conexão e preferências"
            }
            .clickable(role = Role.Button, onClick = abrir),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier.background(cores.surfaceInset, formas.large)
                .border(1.dp, cores.outline, formas.large)
                .padding(horizontal = 10.dp, vertical = 7.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(
                Modifier.size(7.dp)
                    .background(
                        if (estado.reconectando) cores.sobreAtencao else cores.sobreSucesso,
                        androidx.compose.foundation.shape.CircleShape,
                    )
            )
            Spacer(Modifier.width(6.dp))
            Text(
                estado.mandatario.nome,
                style = tipos.labelMedium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
