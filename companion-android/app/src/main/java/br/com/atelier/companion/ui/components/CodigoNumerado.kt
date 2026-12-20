package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

@Composable
fun CodigoNumerado(texto: String, quebrar: Boolean) {
    val linhas = remember(texto) { texto.lines() }
    LazyColumn(
        Modifier.fillMaxSize().background(cores.code),
        contentPadding = PaddingValues(12.dp),
    ) {
        itemsIndexed(linhas) { indice, linha ->
            Row(Modifier.padding(vertical = 3.dp)) {
                Text(
                    "${indice + 1}",
                    Modifier.width(36.dp),
                    style = tipos.labelSmall,
                    color = cores.textSecondary,
                )
                Text(
                    linha,
                    if (quebrar) Modifier else Modifier.horizontalScroll(rememberScrollState()),
                    style = tipos.bodySmall,
                    softWrap = quebrar,
                )
            }
        }
    }
}
