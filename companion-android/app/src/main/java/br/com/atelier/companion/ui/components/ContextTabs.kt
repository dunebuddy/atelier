package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ContextTabs(titulos: List<String>, atual: Int, escolher: (Int) -> Unit) {
    PrimaryTabRow(
        selectedTabIndex = atual,
        containerColor = cores.surface,
        indicator = {
            TabRowDefaults.PrimaryIndicator(
                Modifier.tabIndicatorOffset(atual, matchContentSize = true),
                width = androidx.compose.ui.unit.Dp.Unspecified,
                height = 2.dp,
                color = cores.primary,
            )
        },
    ) {
        titulos.forEachIndexed { indice, titulo ->
            Tab(
                selected = atual == indice,
                onClick = { escolher(indice) },
                selectedContentColor = cores.link,
                unselectedContentColor = cores.textSecondary,
                text = { Text(titulo, style = tipos.labelLarge) },
            )
        }
    }
}
