package br.com.atelier.companion.model

/**
 * Limpador puro de saída de terminal PTY para exibição no Companion Android:
 * remove sequências ANSI (CSI, OSC, charset e escapes de 2 bytes), trata `\r\n`, `\r` isolado
 * (sobrescrevendo a linha atual, como em barras de progresso) e `\b` (backspace na linha atual),
 * aplicando teto de memória preservando o fim mais recente.
 */
object AnsiTerminal {
    const val MAX_CARACTERES = 128 * 1024

    private val REGEX_OSC = Regex("\u001b\\][^\u0007\u001b]*(?:\u0007|\u001b\\\\)")
    private val REGEX_CSI = Regex("\u001b\\[[0-9;?]*[ -/]*[@-~]")
    private val REGEX_CHARSET = Regex("\u001b[()][A-Z0-9]")
    private val REGEX_ESCAPE_CURTO = Regex("\u001b.")

    fun limparSequencias(texto: String): String {
        if (texto.isEmpty()) return texto
        var limpo = REGEX_OSC.replace(texto, "")
        limpo = REGEX_CSI.replace(limpo, "")
        limpo = REGEX_CHARSET.replace(limpo, "")
        limpo = REGEX_ESCAPE_CURTO.replace(limpo, "")
        return limpo.replace("\r\n", "\n")
    }

    fun aplicar(acumulado: String, novoTrecho: String, limite: Int = MAX_CARACTERES): String {
        val limpo = limparSequencias(novoTrecho)
        if (limpo.isEmpty()) return aplicarTeto(acumulado, limite)

        val sb = StringBuilder(acumulado.length + limpo.length)
        sb.append(acumulado)

        for (c in limpo) {
            when (c) {
                '\n' -> sb.append('\n')
                '\r' -> sb.setLength(inicioUltimaLinha(sb))
                '\b' -> {
                    if (sb.length > inicioUltimaLinha(sb)) {
                        sb.setLength(sb.length - 1)
                    }
                }
                '\t' -> sb.append('\t')
                else -> {
                    if (c >= ' ') sb.append(c)
                }
            }
        }
        return aplicarTeto(sb.toString(), limite)
    }

    private fun inicioUltimaLinha(sb: StringBuilder): Int {
        val idx = sb.lastIndexOf("\n")
        return if (idx < 0) 0 else idx + 1
    }

    private fun aplicarTeto(texto: String, limite: Int): String {
        if (limite <= 0) return ""
        if (texto.length <= limite) return texto
        val corte = texto.length - limite
        val proximaQuebra = texto.indexOf('\n', corte)
        return if (proximaQuebra in corte until texto.length - 1) {
            texto.substring(proximaQuebra + 1)
        } else {
            texto.substring(corte)
        }
    }
}
