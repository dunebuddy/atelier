package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

@Composable
fun LeitorMarkdown(texto: String) {
    SelectionContainer {
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(margem),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            texto.split("```").forEachIndexed { indice, bloco ->
                if (indice % 2 == 1) {
                    Text(
                        bloco.substringAfter('\n').trimEnd(),
                        Modifier.fillMaxWidth().background(cores.code, formas.small).padding(14.dp),
                        style = tipos.bodySmall,
                    )
                } else
                    bloco
                        .lines()
                        .filter { it.isNotBlank() }
                        .forEach { linha ->
                            when {
                                linha.startsWith("# ") ->
                                    Text(linha.drop(2), style = tipos.displaySmall)
                                linha.startsWith("## ") ->
                                    Text(
                                        linha.drop(3),
                                        Modifier.padding(top = 16.dp),
                                        style = tipos.headlineSmall,
                                    )
                                linha.startsWith("- ") ->
                                    Row {
                                        Text("•", Modifier.width(20.dp), color = cores.link)
                                        Text(linha.drop(2), style = tipos.bodyLarge)
                                    }
                                else -> Text(linha, style = tipos.bodyLarge)
                            }
                        }
            }
        }
    }
}
