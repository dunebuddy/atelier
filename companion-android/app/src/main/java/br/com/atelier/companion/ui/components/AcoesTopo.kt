package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

@Composable
fun AcoesTopo(titulo: String, voltar: () -> Unit, fim: @Composable RowScope.() -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 6.dp).heightIn(min = 60.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton(voltar, Modifier.testTag("btn_voltar_topo")) {
            Icon(Icons.AutoMirrored.Outlined.ArrowBack, "Voltar")
        }
        Text(
            titulo,
            Modifier.weight(1f),
            style = tipos.titleLarge,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        fim()
    }
}
