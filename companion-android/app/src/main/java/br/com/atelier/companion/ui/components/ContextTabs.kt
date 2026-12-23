package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.theme.*

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ContextTabs(titulos: List<String>, atual: Int, escolher: (Int) -> Unit) {
    val compacto = titulos.size > 3
    val rolavel = compacto || LocalDensity.current.fontScale >= 1.3f
    val abas: @Composable () -> Unit = {
        titulos.forEachIndexed { indice, titulo ->
            if (compacto) {
                Tab(
                    selected = atual == indice,
                    onClick = { escolher(indice) },
                    modifier = Modifier.testTag("aba_${titulo.lowercase()}"),
                    selectedContentColor = cores.link,
                    unselectedContentColor = cores.textSecondary,
                ) {
                    Text(
                        titulo,
                        Modifier.padding(horizontal = 10.dp, vertical = 12.dp),
                        style = tipos.labelLarge,
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            } else {
                Tab(
                    selected = atual == indice,
                    onClick = { escolher(indice) },
                    modifier = Modifier.testTag("aba_${titulo.lowercase()}"),
                    selectedContentColor = cores.link,
                    unselectedContentColor = cores.textSecondary,
                    text = {
                        Text(
                            titulo,
                            style = tipos.labelLarge,
                            maxLines = 1,
                            softWrap = false,
                            overflow = TextOverflow.Ellipsis,
                        )
                    },
                )
            }
        }
    }
    if (rolavel) {
        PrimaryScrollableTabRow(
            selectedTabIndex = atual,
            containerColor = cores.surface,
            edgePadding = if (compacto) 4.dp else 12.dp,
            indicator = {
                TabRowDefaults.PrimaryIndicator(
                    Modifier.tabIndicatorOffset(atual, matchContentSize = true),
                    width = Dp.Unspecified,
                    height = 2.dp,
                    color = cores.primary,
                )
            },
            tabs = abas,
        )
    } else {
        PrimaryTabRow(
            selectedTabIndex = atual,
            containerColor = cores.surface,
            indicator = {
                TabRowDefaults.PrimaryIndicator(
                    Modifier.tabIndicatorOffset(atual, matchContentSize = true),
                    width = Dp.Unspecified,
                    height = 2.dp,
                    color = cores.primary,
                )
            },
            tabs = abas,
        )
    }
}
