package br.com.atelier.companion.theme

import androidx.compose.runtime.*
import androidx.compose.ui.graphics.Color
import br.com.atelier.companion.model.Tema

@Immutable
class AtelierColors(private val p: PaletaAtelier) {
    constructor(escuro: Boolean) : this(PaletasAtelier.de(if (escuro) Tema.ESCURO else Tema.CLARO))

    val escuro = p.escuro
    val frame = Color(p.frame)
    val surface = Color(p.surface)
    val surfaceRaised = Color(p.surfaceRaised)
    val surfaceInset = Color(p.surfaceInset)
    val code = Color(p.code)
    val textPrimary = Color(p.textPrimary)
    val textSecondary = Color(p.textSecondary)
    val outline = Color(p.outline)
    val outlineStrong = Color(p.outlineStrong)
    val primary = Color(p.primary)
    val link = Color(p.link)
    val onPrimary = Color(p.onPrimary)
    val sucesso = Color(p.sucesso)
    val sobreSucesso = Color(p.sobreSucesso)
    val atencao = Color(p.atencao)
    val sobreAtencao = Color(p.sobreAtencao)
    val erro = Color(p.erro)
    val sobreErro = Color(p.sobreErro)
    val info = Color(p.info)
    val sobreInfo = Color(p.sobreInfo)
}

internal val paleta = staticCompositionLocalOf { AtelierColors(true) }
val cores: AtelierColors
    @Composable get() = paleta.current
