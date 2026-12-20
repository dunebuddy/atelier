package br.com.atelier.companion.theme

import androidx.compose.material3.Typography
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.*
import androidx.compose.ui.unit.sp
import br.com.atelier.companion.R

@OptIn(ExperimentalTextApi::class)
private fun familia(id: Int) =
    FontFamily(
        listOf(FontWeight.Normal, FontWeight.Medium, FontWeight.SemiBold).map {
            Font(
                id,
                weight = it,
                variationSettings = FontVariation.Settings(FontVariation.weight(it.weight)),
            )
        }
    )

private val editorial = familia(R.font.fraunces)
private val inter = familia(R.font.inter)
private val mono = familia(R.font.jetbrainsmono)

private fun estilo(
    tamanho: Int,
    altura: Int,
    fonte: FontFamily = inter,
    peso: FontWeight = FontWeight.Normal,
) = TextStyle(fontFamily = fonte, fontSize = tamanho.sp, lineHeight = altura.sp, fontWeight = peso)

val tipos =
    Typography(
        displaySmall = estilo(30, 36, editorial, FontWeight.SemiBold),
        headlineSmall = estilo(24, 30, editorial, FontWeight.Medium),
        titleLarge = estilo(19, 25, editorial, FontWeight.SemiBold),
        titleMedium = estilo(16, 23, inter, FontWeight.SemiBold),
        bodyLarge = estilo(16, 25),
        bodyMedium = estilo(14, 20),
        labelLarge = estilo(14, 20, inter, FontWeight.SemiBold),
        labelMedium = estilo(13, 18, inter, FontWeight.Medium),
        labelSmall = estilo(12, 18, mono),
        bodySmall = estilo(14, 21, mono),
    )
