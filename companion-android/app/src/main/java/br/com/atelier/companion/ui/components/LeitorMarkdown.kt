package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.ImageBitmap
import br.com.atelier.companion.theme.*

/** Tela cheia de Markdown (visualizador de arquivo): [CorpoMarkdown] com rolagem e margem. */
@Composable
fun LeitorMarkdown(
    texto: String,
    onAbrirArquivo: ((String) -> Unit)? = null,
    carregarMiniatura: (suspend (String) -> ImageBitmap?)? = null,
) {
    SelectionContainer {
        CorpoMarkdown(
            texto = texto,
            modifier = Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(margem),
            onAbrirArquivo = onAbrirArquivo,
            carregarMiniatura = carregarMiniatura,
        )
    }
}
