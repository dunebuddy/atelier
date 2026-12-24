package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import br.com.atelier.companion.theme.formas

@Composable
fun BuscaCatalogo(busca: String, dica: String, mudar: (String) -> Unit) {
    OutlinedTextField(
        busca, mudar, Modifier.fillMaxWidth(), singleLine = true, shape = formas.large,
        leadingIcon = { Icon(Icons.Outlined.Search, null) },
        placeholder = { Text(dica) },
    )
}
