package br.com.atelier.companion.ui.components

/** Bloco de Markdown já separado (parser puro, testável em JVM; o desenho fica em [CorpoMarkdown]). */
internal sealed interface BlocoMd {
    data class Titulo(val nivel: Int, val texto: String) : BlocoMd
    data class Paragrafo(val texto: String) : BlocoMd
    data class Item(val marcador: String, val texto: String, val nivel: Int) : BlocoMd
    data class Citacao(val texto: String) : BlocoMd
    data class Codigo(val texto: String, val linguagem: String) : BlocoMd
    data class Tabela(val linhas: List<List<String>>) : BlocoMd
    data object Regua : BlocoMd
}

/** Trecho de texto em linha com seu estilo. */
internal data class TrechoMd(
    val texto: String,
    val negrito: Boolean = false,
    val italico: Boolean = false,
    val codigo: Boolean = false,
    val link: String? = null,
)

internal object MarkdownBlocos {
    private val titulo = Regex("""^(#{1,6})\s+(.*?)\s*#*\s*$""")
    private val marcador = Regex("""^(\s*)([-*+•])\s+(.*)$""")
    private val numerado = Regex("""^(\s*)(\d{1,3})[.)]\s+(.*)$""")
    private val regua = Regex("""^\s{0,3}([-*_])(\s*\1){2,}\s*$""")
    private val separadorTabela = Regex("""^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$""")
    private val linkMd = Regex("""\[([^\]\n]+)]\(([^)\s]+)\)""")
    private val urlSolta = Regex("""https?://[^\s<>()]+""")

    fun blocos(texto: String): List<BlocoMd> {
        val linhas = texto.replace("\r\n", "\n").split('\n')
        val saida = ArrayList<BlocoMd>()
        val paragrafo = ArrayList<String>()

        fun fecharParagrafo() {
            if (paragrafo.isNotEmpty()) {
                saida += BlocoMd.Paragrafo(paragrafo.joinToString("\n"))
                paragrafo.clear()
            }
        }

        var i = 0
        while (i < linhas.size) {
            val linha = linhas[i]
            val aparada = linha.trim()
            when {
                aparada.startsWith("```") -> {
                    fecharParagrafo()
                    val lingua = aparada.removePrefix("```").trim()
                    val corpo = ArrayList<String>()
                    i++
                    while (i < linhas.size && !linhas[i].trim().startsWith("```")) corpo += linhas[i++]
                    saida += BlocoMd.Codigo(corpo.joinToString("\n").trimEnd(), lingua)
                }
                aparada.isEmpty() -> fecharParagrafo()
                titulo.matches(aparada) -> {
                    fecharParagrafo()
                    val m = titulo.matchEntire(aparada)!!
                    saida += BlocoMd.Titulo(m.groupValues[1].length, m.groupValues[2])
                }
                regua.matches(linha) -> {
                    fecharParagrafo()
                    saida += BlocoMd.Regua
                }
                aparada.startsWith("|") && i + 1 < linhas.size && separadorTabela.matches(linhas[i + 1]) -> {
                    fecharParagrafo()
                    val tabela = ArrayList<List<String>>()
                    tabela += celulas(aparada)
                    i += 2 // cabeçalho + separador
                    while (i < linhas.size && linhas[i].trim().startsWith("|")) tabela += celulas(linhas[i++].trim())
                    i-- // o `i++` do laço devolve a linha seguinte
                    saida += BlocoMd.Tabela(tabela)
                }
                aparada.startsWith(">") -> {
                    fecharParagrafo()
                    val corpo = ArrayList<String>()
                    while (i < linhas.size && linhas[i].trim().startsWith(">")) {
                        corpo += linhas[i].trim().removePrefix(">").trim()
                        i++
                    }
                    i--
                    saida += BlocoMd.Citacao(corpo.joinToString("\n"))
                }
                marcador.matches(linha) -> {
                    fecharParagrafo()
                    val m = marcador.matchEntire(linha)!!
                    saida += BlocoMd.Item("•", m.groupValues[3], m.groupValues[1].length / 2)
                }
                numerado.matches(linha) -> {
                    fecharParagrafo()
                    val m = numerado.matchEntire(linha)!!
                    saida += BlocoMd.Item("${m.groupValues[2]}.", m.groupValues[3], m.groupValues[1].length / 2)
                }
                else -> paragrafo += aparada
            }
            i++
        }
        fecharParagrafo()
        return saida
    }

    private fun celulas(linha: String): List<String> =
        linha.trim().removePrefix("|").removeSuffix("|").split('|').map { it.trim() }

    /** `**negrito**`, `*itálico*`, `` `código` ``, `[texto](url)` e URLs soltas. */
    fun trechos(texto: String): List<TrechoMd> {
        val saida = ArrayList<TrechoMd>()

        fun varrer(s: String, negrito: Boolean, italico: Boolean, link: String?) {
            val buf = StringBuilder()

            fun descarregar() {
                if (buf.isNotEmpty()) {
                    saida += TrechoMd(buf.toString(), negrito, italico, false, link)
                    buf.clear()
                }
            }
            var i = 0
            while (i < s.length) {
                val c = s[i]
                if (c == '`') {
                    val f = s.indexOf('`', i + 1)
                    if (f > i + 1) {
                        descarregar()
                        saida += TrechoMd(s.substring(i + 1, f), negrito, italico, true, link)
                        i = f + 1
                        continue
                    }
                }
                if (s.startsWith("**", i) || s.startsWith("__", i)) {
                    val f = s.indexOf(s.substring(i, i + 2), i + 2)
                    if (f > i + 2) {
                        descarregar()
                        varrer(s.substring(i + 2, f), true, italico, link)
                        i = f + 2
                        continue
                    }
                }
                if (c == '*' && i + 1 < s.length && !s[i + 1].isWhitespace() && s[i + 1] != '*') {
                    val f = s.indexOf('*', i + 1)
                    if (f > i + 1 && !s[f - 1].isWhitespace()) {
                        descarregar()
                        varrer(s.substring(i + 1, f), negrito, true, link)
                        i = f + 1
                        continue
                    }
                }
                if (c == '[') {
                    val m = linkMd.matchAt(s, i)
                    if (m != null) {
                        descarregar()
                        varrer(m.groupValues[1], negrito, italico, m.groupValues[2])
                        i += m.value.length
                        continue
                    }
                }
                if (c == 'h' && link == null) {
                    val m = urlSolta.matchAt(s, i)
                    if (m != null) {
                        val url = m.value.trimEnd('.', ',', ';', ':', '!', '?')
                        descarregar()
                        saida += TrechoMd(url, negrito, italico, false, url)
                        i += url.length
                        continue
                    }
                }
                buf.append(c)
                i++
            }
            descarregar()
        }
        varrer(texto, negrito = false, italico = false, link = null)
        return saida
    }
}
