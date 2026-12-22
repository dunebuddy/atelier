package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

/**
 * Markdown sem rolagem própria (cabe dentro de uma `LazyColumn`/card): títulos, listas,
 * negrito/itálico, `código`, blocos de código, citações, tabelas simples e links.
 */
@Composable
fun CorpoMarkdown(texto: String, modifier: Modifier = Modifier) {
    val blocos = remember(texto) { MarkdownBlocos.blocos(texto) }
    val estiloCodigo = SpanStyle(fontFamily = tipos.bodySmall.fontFamily, background = cores.code)
    val estiloLink = SpanStyle(color = cores.link, textDecoration = TextDecoration.Underline)
    fun anotado(s: String): AnnotatedString =
        buildAnnotatedString {
            for (t in MarkdownBlocos.trechos(s)) {
                val estilo =
                    SpanStyle(
                        fontWeight = if (t.negrito) FontWeight.SemiBold else null,
                        fontStyle = if (t.italico) FontStyle.Italic else null,
                    )
                    .let { if (t.codigo) it.merge(estiloCodigo) else it }
                    .let { if (t.link != null) it.merge(estiloLink) else it }
                withStyle(estilo) { append(t.texto) }
            }
        }
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        for (b in blocos) {
            when (b) {
                is BlocoMd.Titulo ->
                    Text(
                        anotado(b.texto),
                        Modifier.padding(top = if (b.nivel <= 2) 6.dp else 2.dp),
                        style = when (b.nivel) {
                            1 -> tipos.titleLarge
                            2 -> tipos.titleMedium
                            else -> tipos.labelLarge
                        },
                    )
                is BlocoMd.Paragrafo -> Text(anotado(b.texto), style = tipos.bodyLarge)
                is BlocoMd.Item ->
                    Row(Modifier.padding(start = (b.nivel * 16).dp)) {
                        Text(b.marcador, Modifier.width(24.dp), color = cores.link, style = tipos.bodyLarge)
                        Text(anotado(b.texto), Modifier.weight(1f), style = tipos.bodyLarge)
                    }
                is BlocoMd.Citacao ->
                    Row(Modifier.height(IntrinsicSize.Min)) {
                        Box(Modifier.width(3.dp).fillMaxHeight().background(cores.outlineStrong))
                        Text(
                            anotado(b.texto),
                            Modifier.padding(start = 10.dp),
                            color = cores.textSecondary,
                            style = tipos.bodyLarge,
                        )
                    }
                is BlocoMd.Codigo ->
                    Text(
                        b.texto,
                        Modifier.fillMaxWidth()
                            .background(cores.code, formas.small)
                            .horizontalScroll(rememberScrollState())
                            .padding(12.dp),
                        style = tipos.bodySmall,
                        softWrap = false,
                    )
                is BlocoMd.Tabela ->
                    Column(Modifier.fillMaxWidth().border(1.dp, cores.outline, formas.small)) {
                        b.linhas.forEachIndexed { r, linha ->
                            Row(
                                Modifier.fillMaxWidth()
                                    .background(if (r == 0) cores.surfaceInset else cores.surfaceRaised)
                                    .padding(horizontal = 8.dp, vertical = 6.dp),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                linha.forEach { celula ->
                                    Text(
                                        anotado(celula),
                                        Modifier.weight(1f),
                                        style = tipos.bodyMedium,
                                        fontWeight = if (r == 0) FontWeight.SemiBold else null,
                                    )
                                }
                            }
                        }
                    }
                BlocoMd.Regua -> HorizontalDivider(color = cores.outline)
            }
        }
    }
}

/** Markdown selecionável, para dentro do card de uma resposta. */
@Composable
fun TextoMarkdown(texto: String, modifier: Modifier = Modifier) {
    SelectionContainer { CorpoMarkdown(texto, modifier) }
}
