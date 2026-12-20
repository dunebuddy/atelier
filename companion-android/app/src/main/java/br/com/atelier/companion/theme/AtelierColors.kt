package br.com.atelier.companion.theme

import androidx.compose.runtime.*
import androidx.compose.ui.graphics.Color

@Immutable
class AtelierColors(val escuro: Boolean) {
    val frame = if (escuro) Color(0xFF1B1A18) else Color(0xFFEBE7DC)
    val surface = if (escuro) Color(0xFF252422) else Color(0xFFFBFAF6)
    val surfaceRaised = if (escuro) Color(0xFF2E2D2A) else Color(0xFFFFFFFF)
    val surfaceInset = if (escuro) Color(0xFF201F1D) else Color(0xFFF4F2EA)
    val code = if (escuro) Color(0xFF1D1C1A) else Color(0xFFF1EEE5)
    val textPrimary = if (escuro) Color(0xFFEBE9E3) else Color(0xFF29261F)
    val textSecondary = if (escuro) Color(0xFFA7A397) else Color(0xFF6A655A)
    val outline = if (escuro) Color(0xFF363430) else Color(0xFFE3DFD3)
    val outlineStrong = if (escuro) Color(0xFF45423C) else Color(0xFFD3CEC0)
    val primary = if (escuro) Color(0xFFE0835F) else Color(0xFFB8572F)
    val link = if (escuro) Color(0xFFE0835F) else Color(0xFF96460F)
    val onPrimary = if (escuro) Color(0xFF1B1A18) else Color(0xFFFFFFFF)
    val sucesso = if (escuro) Color(0xFF283B2C) else Color(0xFFE0EEDF)
    val sobreSucesso = if (escuro) Color(0xFFA3D2AA) else Color(0xFF2C6A39)
    val atencao = if (escuro) Color(0xFF423A21) else Color(0xFFF8EECB)
    val sobreAtencao = if (escuro) Color(0xFFEBD088) else Color(0xFF7D5D06)
    val erro = if (escuro) Color(0xFF462723) else Color(0xFFF8DFDB)
    val sobreErro = if (escuro) Color(0xFFEFA39A) else Color(0xFF922B20)
    val info = if (escuro) Color(0xFF223647) else Color(0xFFDDE9F5)
    val sobreInfo = if (escuro) Color(0xFF9BC3E8) else Color(0xFF1F4F7C)
}

internal val paleta = staticCompositionLocalOf { AtelierColors(true) }
val cores: AtelierColors
    @Composable get() = paleta.current
