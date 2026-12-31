package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material.icons.outlined.ZoomIn
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

/**
 * Markdown sem rolagem própria (cabe dentro de uma `LazyColumn`/card): títulos, listas,
 * negrito/itálico, `código`, blocos de código, citações, tabelas simples, imagens e links clicáveis.
 */
@Composable
fun CorpoMarkdown(
    texto: String,
    modifier: Modifier = Modifier,
    onAbrirArquivo: ((String) -> Unit)? = null,
    carregarMiniatura: (suspend (String) -> ImageBitmap?)? = null,
) {
    val blocos = remember(texto) { MarkdownBlocos.blocos(texto) }
    val uriHandler = LocalUriHandler.current
    val estiloCodigo = SpanStyle(fontFamily = tipos.bodySmall.fontFamily, background = cores.code)
    val estiloLink = SpanStyle(color = cores.link, textDecoration = TextDecoration.Underline)

    fun abrirLink(destino: String) {
        if (MarkdownBlocos.ehDestinoArquivo(destino)) {
            onAbrirArquivo?.invoke(destino)
        } else if (
            destino.startsWith("http://", ignoreCase = true) ||
                destino.startsWith("https://", ignoreCase = true) ||
                destino.startsWith("mailto:", ignoreCase = true)
        ) {
            runCatching { uriHandler.openUri(destino) }
        }
    }

    fun anotado(s: String): AnnotatedString =
        buildAnnotatedString {
            for (t in MarkdownBlocos.trechos(s)) {
                val estilo =
                    SpanStyle(
                        fontWeight = if (t.negrito) FontWeight.SemiBold else null,
                        fontStyle = if (t.italico) FontStyle.Italic else null,
                    )
                        .let { if (t.codigo) it.merge(estiloCodigo) else it }
                val link = t.link
                if (link != null) {
                    val rotulo = if (t.imagemDestino != null) "🖼 ${t.texto}" else t.texto
                    val clicavel =
                        LinkAnnotation.Clickable(
                            tag = link,
                            styles = TextLinkStyles(style = estilo.merge(estiloLink)),
                            linkInteractionListener = { abrirLink(link) },
                        )
                    withLink(clicavel) { append(rotulo) }
                } else {
                    withStyle(estilo) { append(t.texto) }
                }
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
                is BlocoMd.Paragrafo -> {
                    Text(anotado(b.texto), style = tipos.bodyLarge)
                    val imagensInline =
                        remember(b.texto) {
                            MarkdownBlocos.trechos(b.texto)
                                .mapNotNull { t -> t.imagemDestino?.let { t.texto to it } }
                                .distinctBy { it.second }
                        }
                    imagensInline.forEach { (alt, destino) ->
                        CartaoImagemMarkdown(
                            alt = alt,
                            destino = destino,
                            carregarMiniatura = carregarMiniatura,
                            aoClicar = { abrirLink(destino) },
                        )
                    }
                }
                is BlocoMd.Imagem ->
                    CartaoImagemMarkdown(
                        alt = b.alt,
                        destino = b.destino,
                        carregarMiniatura = carregarMiniatura,
                        aoClicar = { abrirLink(b.destino) },
                    )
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

@Composable
private fun CartaoImagemMarkdown(
    alt: String,
    destino: String,
    carregarMiniatura: (suspend (String) -> ImageBitmap?)?,
    aoClicar: () -> Unit,
) {
    val nomeArquivo =
        remember(destino) {
            destino.substringBefore('#').substringBefore('?').substringAfterLast('/').ifBlank { destino }
        }
    val titulo = alt.ifBlank { nomeArquivo }
    val ehLocal = remember(destino) { MarkdownBlocos.ehDestinoArquivo(destino) }
    val miniatura by
        produceState<ImageBitmap?>(null, destino, carregarMiniatura) {
            if (ehLocal && carregarMiniatura != null) {
                value = carregarMiniatura(destino)
            }
        }
    Column(
        Modifier.fillMaxWidth()
            .clip(formas.medium)
            .background(cores.surfaceInset)
            .border(1.dp, cores.outline, formas.medium)
            .clickable(onClick = aoClicar)
            .testTag("cartao_imagem_md"),
    ) {
        if (miniatura != null) {
            Box(Modifier.fillMaxWidth().heightIn(max = 220.dp).background(cores.surface)) {
                Image(
                    bitmap = miniatura!!,
                    contentDescription = titulo,
                    modifier = Modifier.fillMaxWidth().heightIn(min = 120.dp, max = 220.dp),
                    contentScale = ContentScale.Fit,
                )
            }
            HorizontalDivider(color = cores.outline)
        }
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(Icons.Outlined.Image, null, Modifier.size(20.dp), tint = cores.link)
            Column(Modifier.weight(1f)) {
                Text(titulo, style = tipos.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                if (nomeArquivo != titulo) {
                    Text(
                        nomeArquivo,
                        style = tipos.labelSmall,
                        color = cores.textSecondary,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
            Icon(Icons.Outlined.ZoomIn, "Abrir imagem", Modifier.size(18.dp), tint = cores.textSecondary)
        }
    }
}

/** Markdown selecionável, para dentro do card de uma resposta. */
@Composable
fun TextoMarkdown(
    texto: String,
    modifier: Modifier = Modifier,
    onAbrirArquivo: ((String) -> Unit)? = null,
    carregarMiniatura: (suspend (String) -> ImageBitmap?)? = null,
) {
    SelectionContainer { CorpoMarkdown(texto, modifier, onAbrirArquivo, carregarMiniatura) }
}
