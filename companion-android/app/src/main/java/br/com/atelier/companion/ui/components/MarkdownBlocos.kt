package br.com.atelier.companion.ui.components

/** Bloco de Markdown já separado (parser puro, testável em JVM; o desenho fica em [CorpoMarkdown]). */
internal sealed interface BlocoMd {
    data class Titulo(val nivel: Int, val texto: String) : BlocoMd
    data class Paragrafo(val texto: String) : BlocoMd
    data class Item(val marcador: String, val texto: String, val nivel: Int) : BlocoMd
    data class Citacao(val texto: String) : BlocoMd
    data class Codigo(val texto: String, val linguagem: String) : BlocoMd
    data class Tabela(val linhas: List<List<String>>) : BlocoMd
    data class Imagem(val alt: String, val destino: String) : BlocoMd
    data object Regua : BlocoMd
}

/** Trecho de texto em linha com seu estilo. */
internal data class TrechoMd(
    val texto: String,
    val negrito: Boolean = false,
    val italico: Boolean = false,
    val codigo: Boolean = false,
    val link: String? = null,
    val imagemDestino: String? = null,
)

internal object MarkdownBlocos {
    private val titulo = Regex("""^(#{1,6})\s+(.*?)\s*#*\s*$""")
    private val marcador = Regex("""^(\s*)([-*+•])\s+(.*)$""")
    private val numerado = Regex("""^(\s*)(\d{1,3})[.)]\s+(.*)$""")
    private val regua = Regex("""^\s{0,3}([-*_])(\s*\1){2,}\s*$""")
    private val separadorTabela = Regex("""^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$""")
    private val urlSolta = Regex("""(?:https?|file)://[^\s<>()]+""")

    private data class LinkLido(val rotulo: String, val destino: String, val fimExclusivo: Int)

    /**
     * Lê `[rotulo](destino)` ou `![rotulo](destino)` a partir de [inicio], suportando destinos
     * delimitados por `<...>` (com espaços/parênteses) e parênteses balanceados (ex.: `foto (1).png`).
     */
    private fun lerLinkOuImagem(s: String, inicio: Int, ehImagem: Boolean): LinkLido? {
        var i = inicio
        if (ehImagem) {
            if (i >= s.length || s[i] != '!') return null
            i++
        }
        if (i >= s.length || s[i] != '[') return null
        val iniRotulo = i + 1
        var fimRotulo = -1
        var j = iniRotulo
        while (j < s.length) {
            val ch = s[j]
            if (ch == '\n' || ch == '\r') return null
            if (ch == ']') {
                fimRotulo = j
                break
            }
            j++
        }
        if (fimRotulo < 0) return null
        val rotulo = s.substring(iniRotulo, fimRotulo)
        if (!ehImagem && rotulo.isEmpty()) return null
        val abreParen = fimRotulo + 1
        if (abreParen >= s.length || s[abreParen] != '(') return null
        var k = abreParen + 1
        while (k < s.length && (s[k] == ' ' || s[k] == '\t')) k++
        if (k >= s.length) return null

        val destino: String
        val fimExclusivo: Int
        if (s[k] == '<') {
            val fechaAng = s.indexOf('>', k + 1)
            if (fechaAng <= k + 1) return null
            val dentro = s.substring(k + 1, fechaAng)
            if ('\n' in dentro || '\r' in dentro) return null
            destino = dentro.trim()
            var p = fechaAng + 1
            while (p < s.length && s[p] != ')' && s[p] != '\n' && s[p] != '\r') p++
            if (p >= s.length || s[p] != ')') return null
            fimExclusivo = p + 1
        } else {
            var prof = 1
            var p = k
            var fechaParen = -1
            while (p < s.length) {
                val ch = s[p]
                if (ch == '\n' || ch == '\r') return null
                when (ch) {
                    '(' -> prof++
                    ')' -> {
                        prof--
                        if (prof == 0) {
                            fechaParen = p
                            break
                        }
                    }
                }
                p++
            }
            if (fechaParen <= k) return null
            var bruto = s.substring(k, fechaParen).trim()
            // Remove título opcional no final: `(destino "título")` ou `(destino 'título')`
            val semTitulo =
                when {
                    bruto.endsWith("\"") && bruto.contains(" \"") ->
                        bruto.substringBeforeLast(" \"").trim()
                    bruto.endsWith("'") && bruto.contains(" '") ->
                        bruto.substringBeforeLast(" '").trim()
                    else -> bruto
                }
            bruto = semTitulo
            if (bruto.isEmpty()) return null
            // Se houver espaço solto fora de `<...>`, só aceita se parecer destino de arquivo (ex.: `foto (1).png`).
            if (bruto.any { it.isWhitespace() } && !ehDestinoArquivo(bruto)) return null
            destino = bruto
            fimExclusivo = fechaParen + 1
        }
        if (destino.isEmpty()) return null
        return LinkLido(rotulo, destino, fimExclusivo)
    }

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
                lerLinkOuImagem(aparada, 0, ehImagem = true)?.fimExclusivo == aparada.length -> {
                    fecharParagrafo()
                    val lido = lerLinkOuImagem(aparada, 0, ehImagem = true)!!
                    saida += BlocoMd.Imagem(lido.rotulo.trim(), lido.destino)
                }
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

    /** `**negrito**`, `*itálico*`, `` `código` ``, `![alt](destino)`, `[texto](url)` e URLs `http(s)://`/`file://` soltas. */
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
                if (c == '!') {
                    val lido = lerLinkOuImagem(s, i, ehImagem = true)
                    if (lido != null) {
                        descarregar()
                        val destino = lido.destino
                        val alt =
                            lido.rotulo.trim().ifEmpty {
                                destino.substringBefore('#').substringBefore('?').substringAfterLast('/').substringAfterLast('\\').ifBlank { "Imagem" }
                            }
                        saida += TrechoMd(alt, negrito, italico, codigo = false, link = destino, imagemDestino = destino)
                        i = lido.fimExclusivo
                        continue
                    }
                }
                if (c == '[') {
                    val lido = lerLinkOuImagem(s, i, ehImagem = false)
                    if (lido != null) {
                        descarregar()
                        varrer(lido.rotulo, negrito, italico, lido.destino)
                        i = lido.fimExclusivo
                        continue
                    }
                }
                if ((c == 'h' || c == 'f') && link == null) {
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

    /** Indica se o destino de um link/imagem aponta para arquivo local ou caminho (não web/mailto). */
    fun ehDestinoArquivo(destino: String): Boolean {
        val d = destino.trim()
        if (d.isEmpty()) return false
        val lower = d.lowercase()
        if (lower.startsWith("http://") || lower.startsWith("https://") ||
            lower.startsWith("mailto:") || lower.startsWith("tel:")
        ) {
            return false
        }
        if (lower.startsWith("file://") || d.startsWith("/") || d.startsWith("@bancada/") ||
            d.startsWith("./") || d.startsWith("../")
        ) {
            return true
        }
        if (d.length >= 3 && d[0].isLetter() && d[1] == ':' && (d[2] == '\\' || d[2] == '/')) {
            return true
        }
        if ("://" in d) return false
        val semAncora = d.substringBefore('#').substringBefore('?')
        return '/' in semAncora || '.' in semAncora.substringAfterLast('/')
    }
}
