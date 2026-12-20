package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

@Composable
fun ContagemDiff(arquivo: ArquivoAlterado) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Text("+${arquivo.adicoes}", color = cores.sobreSucesso, style = tipos.bodySmall)
        Text("−${arquivo.remocoes}", color = cores.sobreErro, style = tipos.bodySmall)
        Icon(Icons.Outlined.ChevronRight, "Ver alterações", tint = cores.textSecondary)
    }
}
