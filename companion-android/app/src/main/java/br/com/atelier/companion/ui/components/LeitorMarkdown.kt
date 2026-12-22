package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import br.com.atelier.companion.theme.*

/** Tela cheia de Markdown (visualizador de arquivo): [CorpoMarkdown] com rolagem e margem. */
@Composable
fun LeitorMarkdown(texto: String) {
    SelectionContainer {
        CorpoMarkdown(
            texto,
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(margem),
        )
    }
}
