package br.com.atelier.companion.theme

import br.com.atelier.companion.model.Tema
import kotlin.math.pow

/** Cores de um tema como RGB opaco ARGB (`0xFFRRGGBB`). Puro Kotlin: testável na JVM. */
class PaletaAtelier(
    val escuro: Boolean,
    val frame: Int,
    val surface: Int,
    val surfaceRaised: Int,
    val surfaceInset: Int,
    val code: Int,
    val textPrimary: Int,
    val textSecondary: Int,
    val outline: Int,
    val outlineStrong: Int,
    val primary: Int,
    val link: Int,
    val onPrimary: Int,
    val sucesso: Int,
    val sobreSucesso: Int,
    val atencao: Int,
    val sobreAtencao: Int,
    val erro: Int,
    val sobreErro: Int,
    val info: Int,
    val sobreInfo: Int,
)

object PaletasAtelier {
    private const val OPACO = 0xFF000000.toInt()
    private fun c(rgb: Int) = OPACO or rgb

    fun de(tema: Tema): PaletaAtelier =
        when (tema) {
            Tema.ESCURO -> ESCURO
            Tema.CLARO -> CLARO
            Tema.NORD ->
                toml(true, 0x242933, 0x2e3440, 0x353c4a, 0x2a303b, 0x272c36, 0xeceff4, 0xb5bdcc,
                    0x3b4252, 0x4c566a, 0x88c0d0, 0x242933, 0xa3be8c, 0xebcb8b, 0xbf616a, 0x81a1c1)
            Tema.CATPPUCCIN_LATTE ->
                toml(false, 0xe6e9ef, 0xeff1f5, 0xf6f7fa, 0xe9ecf2, 0xe6e9ef, 0x4c4f69, 0x5c5f77,
                    0xccd0da, 0xbcc0cc, 0x8839ef, 0xffffff, 0x40a02b, 0xdf8e1d, 0xd20f39, 0x1e66f5)
            Tema.CATPPUCCIN_FRAPPE ->
                toml(true, 0x292c3c, 0x303446, 0x353a4e, 0x2c3041, 0x292c3c, 0xc6d0f5, 0xb5bfe2,
                    0x414559, 0x51576d, 0xca9ee6, 0x303446, 0xa6d189, 0xe5c890, 0xe78284, 0x8caaee)
            Tema.CATPPUCCIN_MACCHIATO ->
                toml(true, 0x1e2030, 0x24273a, 0x2a2e45, 0x212436, 0x1e2030, 0xcad3f5, 0xb8c0e0,
                    0x363a4f, 0x494d64, 0xc6a0f6, 0x24273a, 0xa6da95, 0xeed49f, 0xed8796, 0x8aadf4)
            Tema.CATPPUCCIN_MOCHA ->
                toml(true, 0x181825, 0x1e1e2e, 0x24243a, 0x1b1b29, 0x181825, 0xcdd6f4, 0xbac2de,
                    0x313244, 0x45475a, 0xcba6f7, 0x1e1e2e, 0xa6e3a1, 0xf9e2af, 0xf38ba8, 0x89b4fa)
            Tema.TOKYO_NIGHT ->
                toml(true, 0x16161e, 0x1a1b26, 0x1f2335, 0x1c1d29, 0x16161e, 0xc0caf5, 0xa9b1d6,
                    0x292e42, 0x3b4261, 0x7aa2f7, 0x16161e, 0x9ece6a, 0xe0af68, 0xf7768e, 0x7dcfff)
            Tema.DRACULA ->
                toml(true, 0x21222c, 0x282a36, 0x2f3241, 0x252631, 0x21222c, 0xf8f8f2, 0xc9c9c3,
                    0x343746, 0x44475a, 0xbd93f9, 0x21222c, 0x50fa7b, 0xf1fa8c, 0xff5555, 0x8be9fd)
            Tema.GRUVBOX_ESCURO ->
                toml(true, 0x1d2021, 0x282828, 0x32302f, 0x242424, 0x1d2021, 0xebdbb2, 0xd5c4a1,
                    0x3c3836, 0x504945, 0xfe8019, 0x1d2021, 0xb8bb26, 0xfabd2f, 0xfb4934, 0x83a598)
            Tema.ONE_DARK ->
                toml(true, 0x21252b, 0x282c34, 0x2c313a, 0x252930, 0x21252b, 0xdcdfe4, 0xabb2bf,
                    0x323842, 0x3e4451, 0x61afef, 0x21252b, 0x98c379, 0xe5c07b, 0xe06c75, 0x56b6c2)
            Tema.SOLARIZED_CLARO ->
                toml(false, 0xeee8d5, 0xfdf6e3, 0xfffbf0, 0xf5efdc, 0xeee8d5, 0x073642, 0x586e75,
                    0xe9e2cb, 0xd9d2bb, 0x268bd2, 0xfdf6e3, 0x859900, 0xb58900, 0xdc322f, 0x2aa198)
            Tema.ROSE_PINE ->
                toml(true, 0x191724, 0x1f1d2e, 0x26233a, 0x1c1a29, 0x191724, 0xe0def4, 0x908caa,
                    0x26233a, 0x403d52, 0xc4a7e7, 0x191724, 0x8fbf9f, 0xf6c177, 0xeb6f92, 0x9ccfd8)
            Tema.SISTEMA,
            Tema.DESKTOP -> ESCURO
        }

    /** Tema original do Companion (valores fixos, anteriores aos temas do desktop). */
    private val ESCURO =
        PaletaAtelier(
            true, c(0x1B1A18), c(0x252422), c(0x2E2D2A), c(0x201F1D), c(0x1D1C1A), c(0xEBE9E3),
            c(0xA7A397), c(0x363430), c(0x45423C), c(0xE0835F), c(0xE0835F), c(0x1B1A18),
            c(0x283B2C), c(0xA3D2AA), c(0x423A21), c(0xEBD088), c(0x462723), c(0xEFA39A),
            c(0x223647), c(0x9BC3E8),
        )
    private val CLARO =
        PaletaAtelier(
            false, c(0xEBE7DC), c(0xFBFAF6), c(0xFFFFFF), c(0xF4F2EA), c(0xF1EEE5), c(0x29261F),
            c(0x6A655A), c(0xE3DFD3), c(0xD3CEC0), c(0xB8572F), c(0x96460F), c(0xFFFFFF),
            c(0xE0EEDF), c(0x2C6A39), c(0xF8EECB), c(0x7D5D06), c(0xF8DFDB), c(0x922B20),
            c(0xDDE9F5), c(0x1F4F7C),
        )

    /**
     * Tokens `[cores]` do TOML mapeados 1:1; pílulas de estado derivadas das `[etiquetas]`
     * (fundo = etiqueta diluída sobre `bg`; texto = etiqueta puxada para `texto` até o contraste).
     */
    private fun toml(
        escuro: Boolean,
        moldura: Int,
        bg: Int,
        bgElev: Int,
        bgFundo: Int,
        codigo: Int,
        texto: Int,
        texto2: Int,
        borda: Int,
        bordaForte: Int,
        acento: Int,
        acentoTexto: Int,
        verde: Int,
        amarelo: Int,
        vermelho: Int,
        azul: Int,
    ): PaletaAtelier {
        val dose = if (escuro) 0.20f else 0.16f
        fun fundo(e: Int) = misturar(c(bg), c(e), dose)
        fun texto(e: Int) = garantirContraste(c(e), fundo(e), c(texto))
        return PaletaAtelier(
            escuro, c(moldura), c(bg), c(bgElev), c(bgFundo), c(codigo), c(texto), c(texto2),
            c(borda), c(bordaForte), c(acento), c(acento), c(acentoTexto),
            fundo(verde), texto(verde), fundo(amarelo), texto(amarelo),
            fundo(vermelho), texto(vermelho), fundo(azul), texto(azul),
        )
    }

    /** Mistura linear em sRGB: `fracao` da cor [topo] sobre [base]. */
    fun misturar(base: Int, topo: Int, fracao: Float): Int {
        fun canal(s: Int) =
            (((base shr s) and 0xFF) * (1 - fracao) + ((topo shr s) and 0xFF) * fracao)
                .toInt()
                .coerceIn(0, 255)
        return OPACO or (canal(16) shl 16) or (canal(8) shl 8) or canal(0)
    }

    fun luminancia(cor: Int): Double {
        fun lin(s: Int): Double {
            val v = ((cor shr s) and 0xFF) / 255.0
            return if (v <= 0.03928) v / 12.92 else ((v + 0.055) / 1.055).pow(2.4)
        }
        return 0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
    }

    /** Razão de contraste WCAG entre duas cores. */
    fun contraste(a: Int, b: Int): Double {
        val la = luminancia(a)
        val lb = luminancia(b)
        return (maxOf(la, lb) + 0.05) / (minOf(la, lb) + 0.05)
    }

    /** Aproxima [cor] de [alvo] em passos até alcançar [minimo]:1 sobre [fundo]. */
    fun garantirContraste(cor: Int, fundo: Int, alvo: Int, minimo: Double = 4.5): Int {
        var atual = cor
        var passo = 0
        while (contraste(atual, fundo) < minimo && passo < 20) {
            passo++
            atual = misturar(cor, alvo, passo * 0.05f)
        }
        return atual
    }
}
