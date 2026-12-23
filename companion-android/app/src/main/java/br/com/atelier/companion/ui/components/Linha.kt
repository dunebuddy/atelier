package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

@Composable
fun Linha(
    icone: ImageVector,
    titulo: String,
    detalhe: String? = null,
    destaque: Boolean = false,
    fim: @Composable () -> Unit = {},
    maxLinhas: Int = 3,
    marca: (@Composable () -> Unit)? = null,
    modifier: Modifier = Modifier,
    aoTocar: () -> Unit,
) {
    Row(
        modifier.fillMaxWidth()
            .heightIn(min = 52.dp)
            .clip(formas.small)
            .clickable(onClick = aoTocar)
            .padding(vertical = 9.dp, horizontal = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (marca != null) Box(Modifier.size(22.dp), Alignment.Center) { marca() }
        else
            Icon(
                icone,
                null,
                Modifier.size(22.dp),
                tint = if (destaque) cores.link else cores.textSecondary,
            )
        Column(Modifier.weight(1f)) {
            Text(
                titulo,
                style = tipos.bodyLarge,
                maxLines = maxLinhas,
                overflow = TextOverflow.Ellipsis,
            )
            if (detalhe != null)
                Text(detalhe, style = tipos.labelMedium, color = cores.textSecondary)
        }
        fim()
    }
}
