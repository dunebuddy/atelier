package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import br.com.atelier.companion.theme.*

@Composable
fun Secao(titulo: String, contador: Int? = null) {
    Row(
        Modifier.fillMaxWidth().padding(top = 22.dp, bottom = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            titulo.uppercase(),
            Modifier.weight(1f),
            color = cores.textSecondary,
            style = tipos.labelMedium.copy(letterSpacing = 1.sp),
        )
        if (contador != null)
            Text(contador.toString(), color = cores.link, style = tipos.labelLarge)
    }
}
