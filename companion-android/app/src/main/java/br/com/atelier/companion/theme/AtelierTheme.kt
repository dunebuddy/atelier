package br.com.atelier.companion.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.*
import androidx.compose.runtime.*
import br.com.atelier.companion.model.Tema

@Composable
fun AtelierTheme(tema: Tema, temaDesktop: Tema? = null, conteudo: @Composable () -> Unit) {
    val efetivo = tema.resolver(temaDesktop, isSystemInDarkTheme())
    val escuro = efetivo.baseEscura
    val c = remember(efetivo) { AtelierColors(PaletasAtelier.de(efetivo)) }
    val base = if (escuro) darkColorScheme() else lightColorScheme()
    val esquema =
        base.copy(
            primary = c.primary,
            onPrimary = c.onPrimary,
            surfaceTint = c.surface,
            primaryContainer = c.surfaceInset,
            onPrimaryContainer = c.link,
            secondary = c.link,
            onSecondary = c.onPrimary,
            secondaryContainer = c.surfaceRaised,
            onSecondaryContainer = c.textPrimary,
            background = c.frame,
            onBackground = c.textPrimary,
            surface = c.surface,
            onSurface = c.textPrimary,
            surfaceVariant = c.surfaceInset,
            surfaceContainer = c.surfaceRaised,
            surfaceContainerHigh = c.surfaceRaised,
            surfaceContainerHighest = c.surfaceRaised,
            surfaceContainerLow = c.surfaceInset,
            onSurfaceVariant = c.textSecondary,
            outline = c.outlineStrong,
            outlineVariant = c.outline,
            error = c.sobreErro,
            errorContainer = c.erro,
            onErrorContainer = c.sobreErro,
        )
    CompositionLocalProvider(paleta provides c) {
        MaterialTheme(
            colorScheme = esquema,
            typography = tipos,
            shapes = formas,
            content = conteudo,
        )
    }
}
