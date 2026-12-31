package br.com.atelier.companion.model

import java.io.File

enum class TipoVisualizacaoArquivo {
    IMAGEM_RASTER,
    SVG,
    MARKDOWN,
    TEXTO_CODIGO,
    BINARIO_EXTERNO,
}

/** Classificação pura (JVM-safe) de MIME, extensões e nome seguro de cache P0. */
object TipoArquivoMidia {
    private val extensoesRaster = setOf("png", "jpg", "jpeg", "webp", "gif", "bmp", "ico", "heic", "heif")
    private val extensoesMarkdown = setOf("md", "markdown")
    private val extensoesBinario = setOf(
        "pdf", "zip", "tar", "gz", "tgz", "7z", "rar", "bz2", "xz",
        "apk", "aab", "jar", "so", "dll", "exe", "bin", "wasm",
        "mp4", "webm", "mov", "mkv", "avi", "mp3", "wav", "ogg", "m4a", "flac", "opus",
        "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "db", "sqlite",
    )
    private val extensoesTexto = setOf(
        "txt", "log", "csv", "tsv", "json", "jsonl", "xml", "html", "htm", "css", "scss", "less",
        "rs", "kt", "kts", "java", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "rb", "go", "php",
        "c", "h", "cc", "cpp", "hpp", "cs", "swift", "sql", "sh", "bash", "zsh", "fish", "ps1",
        "toml", "yaml", "yml", "ini", "conf", "cfg", "properties", "env", "gradle", "cmake",
        "diff", "patch", "graphql", "proto", "dockerfile", "makefile",
    )

    fun extensao(caminho: String): String {
        val nome = caminho.substringBefore('#').substringBefore('?').substringAfterLast('/').substringAfterLast('\\')
        val ponto = nome.lastIndexOf('.')
        return if (ponto > 0 && ponto < nome.lastIndex) nome.substring(ponto + 1).lowercase() else ""
    }

    fun mimeResolvido(mime: String?, caminho: String): String {
        val limpo = mime?.substringBefore(';')?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }
        if (limpo != null && limpo != "application/octet-stream") return limpo
        return when (extensao(caminho)) {
            "png" -> "image/png"
            "jpg", "jpeg" -> "image/jpeg"
            "webp" -> "image/webp"
            "gif" -> "image/gif"
            "bmp" -> "image/bmp"
            "heic" -> "image/heic"
            "heif" -> "image/heif"
            "svg" -> "image/svg+xml"
            "md", "markdown" -> "text/markdown"
            "pdf" -> "application/pdf"
            "json", "jsonl" -> "application/json"
            "xml" -> "application/xml"
            "html", "htm" -> "text/html"
            "css" -> "text/css"
            "csv" -> "text/csv"
            "txt", "log" -> "text/plain"
            "zip" -> "application/zip"
            "mp4" -> "video/mp4"
            "mp3" -> "audio/mpeg"
            "wav" -> "audio/wav"
            in extensoesTexto -> "text/plain"
            else -> limpo ?: "application/octet-stream"
        }
    }

    fun ehSvg(mime: String?, caminho: String): Boolean =
        mimeResolvido(mime, caminho) == "image/svg+xml" || extensao(caminho) == "svg"

    fun ehImagemRaster(mime: String?, caminho: String): Boolean {
        if (ehSvg(mime, caminho)) return false
        val m = mimeResolvido(mime, caminho)
        return m.startsWith("image/") || extensao(caminho) in extensoesRaster
    }

    fun ehMarkdown(mime: String?, caminho: String): Boolean {
        val m = mimeResolvido(mime, caminho)
        return m == "text/markdown" || m == "text/x-markdown" || extensao(caminho) in extensoesMarkdown
    }

    fun ehTextoOuSvg(mime: String?, caminho: String): Boolean {
        if (ehSvg(mime, caminho) || ehMarkdown(mime, caminho)) return true
        val m = mimeResolvido(mime, caminho)
        if (m.startsWith("text/")) return true
        if (m in setOf("application/json", "application/xml", "application/javascript", "application/x-yaml", "application/toml")) {
            return true
        }
        val ext = extensao(caminho)
        if (ext in extensoesTexto) return true
        if (ext in extensoesBinario || ext in extensoesRaster) return false
        val nomeBase = caminho.substringBefore('#').substringAfterLast('/').lowercase()
        return nomeBase in setOf("dockerfile", "makefile", "justfile", "readme", "license", ".gitignore", ".env")
    }

    fun classificar(arquivo: EntradaPastaTrabalho): TipoVisualizacaoArquivo {
        if (ehSvg(arquivo.mime, arquivo.caminho)) return TipoVisualizacaoArquivo.SVG
        if (ehImagemRaster(arquivo.mime, arquivo.caminho) || arquivo.imagem != null) {
            return TipoVisualizacaoArquivo.IMAGEM_RASTER
        }
        if (ehMarkdown(arquivo.mime, arquivo.caminho)) return TipoVisualizacaoArquivo.MARKDOWN
        val ext = extensao(arquivo.caminho)
        val m = mimeResolvido(arquivo.mime, arquivo.caminho)
        if (m == "application/pdf" || ext in extensoesBinario) {
            return TipoVisualizacaoArquivo.BINARIO_EXTERNO
        }
        if (arquivo.conteudo.isEmpty() && (arquivo.arquivoLocalCache != null || arquivo.dadosBytes != null) && !ehTextoOuSvg(arquivo.mime, arquivo.caminho)) {
            return TipoVisualizacaoArquivo.BINARIO_EXTERNO
        }
        return TipoVisualizacaoArquivo.TEXTO_CODIGO
    }

    /** Nome seguro e determinístico para gravar um arquivo baixado no cache P0 sem traversal. */
    fun nomeCacheP0(caminho: String): String =
        caminho.replace(Regex("[^A-Za-z0-9._-]"), "_").trimStart('.').ifEmpty { "arquivo" }

    fun arquivoCacheP0(diretorio: File, caminho: String): File =
        File(diretorio, nomeCacheP0(caminho))

    const val EXPIRACAO_CACHE_P0_MS: Long = 24L * 60 * 60 * 1000L

    /** Remove arquivos antigos (> 24h) do diretório de cache P0 para limitar uso de disco. */
    fun podarCacheP0Antigos(
        diretorio: File,
        agoraMs: Long = System.currentTimeMillis(),
        idadeMaximaMs: Long = EXPIRACAO_CACHE_P0_MS,
    ) {
        val corte = agoraMs - idadeMaximaMs
        diretorio.listFiles()
            ?.filter { it.isFile && it.lastModified() < corte }
            ?.forEach { it.delete() }
    }

    /** `true` para URLs `file://`, caminhos Unix `/...`, drive Windows `X:\...`/`X:/...` ou UNC estendido `\\?\...`. */
    fun ehCaminhoAbsolutoOuUrlArquivo(caminho: String): Boolean {
        val c = caminho.trim()
        if (c.isEmpty()) return false
        if (c.startsWith("file://", ignoreCase = true) || c.startsWith("/") || c.startsWith("""\\?\""")) {
            return true
        }
        return c.length >= 3 && c[0].isLetter() && c[1] == ':' && (c[2] == '\\' || c[2] == '/')
    }
}
