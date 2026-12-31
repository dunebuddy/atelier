package br.com.atelier.companion.platform.arquivos

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import androidx.core.content.FileProvider
import br.com.atelier.companion.model.EntradaPastaTrabalho
import br.com.atelier.companion.model.TipoArquivoMidia
import java.io.File
import java.io.InputStream
import java.util.Base64
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Operações nativas de arquivo no Android (API 30+): decodificação segura de bitmap contra OOM,
 * gravação na Galeria/Downloads via MediaStore e abertura/compartilhamento via FileProvider.
 */
object AcoesArquivoAndroid {
    private const val PASTA_COMPARTILHAR = "compartilhar"
    private const val PASTA_P0 = "p0"
    private const val EXPIRACAO_CACHE_MS = 24L * 60 * 60 * 1000L

    /**
     * Decodifica um [Bitmap] respeitando o teto [maxLadoPx] com dois passos (`inJustDecodeBounds`),
     * evitando OOM em fotos ou capturas muito grandes, e aplicando a orientação EXIF (rotação/espelho).
     */
    fun decodificarBitmapSeguro(
        arquivo: File?,
        bytes: ByteArray?,
        maxLadoPx: Int = 4096,
    ): Bitmap? {
        if (arquivo != null && arquivo.exists()) {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(arquivo.absolutePath, bounds)
            val sample = calcularInSampleSize(bounds.outWidth, bounds.outHeight, maxLadoPx)
            val opts =
                BitmapFactory.Options().apply {
                    inSampleSize = sample
                    inPreferredConfig = Bitmap.Config.ARGB_8888
                }
            val bruto = runCatching { BitmapFactory.decodeFile(arquivo.absolutePath, opts) }.getOrNull() ?: return null
            val orientacao =
                runCatching {
                    ExifInterface(arquivo).getAttributeInt(
                        ExifInterface.TAG_ORIENTATION,
                        ExifInterface.ORIENTATION_NORMAL,
                    )
                }.getOrDefault(ExifInterface.ORIENTATION_NORMAL)
            return aplicarOrientacaoExif(bruto, orientacao)
        }
        if (bytes != null && bytes.isNotEmpty()) {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
            val sample = calcularInSampleSize(bounds.outWidth, bounds.outHeight, maxLadoPx)
            val opts =
                BitmapFactory.Options().apply {
                    inSampleSize = sample
                    inPreferredConfig = Bitmap.Config.ARGB_8888
                }
            val bruto = runCatching { BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts) }.getOrNull() ?: return null
            val orientacao =
                runCatching {
                    bytes.inputStream().use { inp ->
                        ExifInterface(inp).getAttributeInt(
                            ExifInterface.TAG_ORIENTATION,
                            ExifInterface.ORIENTATION_NORMAL,
                        )
                    }
                }.getOrDefault(ExifInterface.ORIENTATION_NORMAL)
            return aplicarOrientacaoExif(bruto, orientacao)
        }
        return null
    }

    internal fun rotacaoExifGraus(orientacao: Int): Int =
        when (orientacao) {
            ExifInterface.ORIENTATION_ROTATE_90, ExifInterface.ORIENTATION_TRANSPOSE -> 90
            ExifInterface.ORIENTATION_ROTATE_180 -> 180
            ExifInterface.ORIENTATION_ROTATE_270, ExifInterface.ORIENTATION_TRANSVERSE -> 270
            else -> 0
        }

    private fun aplicarOrientacaoExif(bitmap: Bitmap, orientacao: Int): Bitmap {
        val matriz = Matrix()
        when (orientacao) {
            ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matriz.setScale(-1f, 1f)
            ExifInterface.ORIENTATION_ROTATE_180 -> matriz.setRotate(180f)
            ExifInterface.ORIENTATION_FLIP_VERTICAL -> matriz.setScale(1f, -1f)
            ExifInterface.ORIENTATION_TRANSPOSE -> {
                matriz.setRotate(90f)
                matriz.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_90 -> matriz.setRotate(90f)
            ExifInterface.ORIENTATION_TRANSVERSE -> {
                matriz.setRotate(270f)
                matriz.postScale(-1f, 1f)
            }
            ExifInterface.ORIENTATION_ROTATE_270 -> matriz.setRotate(270f)
            else -> return bitmap
        }
        return runCatching {
            val girado = Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matriz, true)
            if (girado != bitmap) bitmap.recycle()
            girado
        }.getOrDefault(bitmap)
    }

    internal fun calcularInSampleSize(largura: Int, altura: Int, maxLadoPx: Int): Int {
        if (largura <= 0 || altura <= 0 || maxLadoPx <= 0) return 1
        var sample = 1
        while (largura / sample > maxLadoPx || altura / sample > maxLadoPx) {
            sample *= 2
        }
        return sample
    }

    /** Garante um [File] dentro de um caminho autorizado no `file_paths.xml` (`p0/` ou `compartilhar/`). */
    suspend fun garantirArquivoCompartilhavel(
        context: Context,
        arquivo: EntradaPastaTrabalho,
    ): File? =
        withContext(Dispatchers.IO) {
            val local = arquivo.arquivoLocalCache
            if (local != null && local.exists() && estaEmPastaAutorizada(context, local)) {
                return@withContext local
            }
            val pasta = File(context.cacheDir, PASTA_COMPARTILHAR).apply { mkdirs() }
            limparAntigos(pasta)
            val nomeLimpo = nomeArquivoSeguro(arquivo.caminho)
            val destino = File(pasta, nomeLimpo)
            when {
                local != null && local.exists() -> {
                    local.inputStream().use { inp -> destino.outputStream().use { inp.copyTo(it) } }
                    destino
                }
                arquivo.dadosBytes != null -> {
                    destino.writeBytes(arquivo.dadosBytes)
                    destino
                }
                arquivo.imagem != null -> {
                    destino.writeBytes(arquivo.imagem.toByteArray())
                    destino
                }
                arquivo.conteudo.isNotEmpty() -> {
                    destino.writeBytes(arquivo.conteudo.toByteArray(Charsets.UTF_8))
                    destino
                }
                else -> null
            }
        }

    fun uriFileProvider(context: Context, file: File): Uri =
        FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", file)

    /**
     * Salva na Galeria (`MediaStore.Images.Media`) se for imagem raster ou em Downloads
     * (`MediaStore.Downloads`) para os demais tipos. API 30+, sem `WRITE_EXTERNAL_STORAGE`.
     */
    suspend fun salvarNoDispositivo(
        context: Context,
        arquivo: EntradaPastaTrabalho,
    ): Result<String> =
        withContext(Dispatchers.IO) {
            runCatching {
                val mime = TipoArquivoMidia.mimeResolvido(arquivo.mime, arquivo.caminho)
                val ehImagemRaster = TipoArquivoMidia.ehImagemRaster(mime, arquivo.caminho)
                val nome = nomeArquivoSeguro(arquivo.caminho)
                val resolver = context.contentResolver
                val colecao =
                    if (ehImagemRaster) MediaStore.Images.Media.EXTERNAL_CONTENT_URI
                    else MediaStore.Downloads.EXTERNAL_CONTENT_URI
                val subpasta =
                    if (ehImagemRaster) "${Environment.DIRECTORY_PICTURES}/Atelier"
                    else "${Environment.DIRECTORY_DOWNLOADS}/Atelier"
                val valores =
                    ContentValues().apply {
                        put(MediaStore.MediaColumns.DISPLAY_NAME, nome)
                        put(MediaStore.MediaColumns.MIME_TYPE, mime)
                        put(MediaStore.MediaColumns.RELATIVE_PATH, subpasta)
                        put(MediaStore.MediaColumns.IS_PENDING, 1)
                    }
                val uri = resolver.insert(colecao, valores)
                    ?: error("Não foi possível criar o arquivo no armazenamento.")
                try {
                    resolver.openOutputStream(uri)?.use { saida ->
                        abrirStreamFonte(arquivo)?.use { entrada -> entrada.copyTo(saida) }
                            ?: error("Conteúdo indisponível para salvar.")
                    } ?: error("Não foi possível gravar o arquivo.")
                    valores.clear()
                    valores.put(MediaStore.MediaColumns.IS_PENDING, 0)
                    resolver.update(uri, valores, null, null)
                } catch (e: Exception) {
                    runCatching { resolver.delete(uri, null, null) }
                    throw e
                }
                if (ehImagemRaster) "Salvo na galeria" else "Salvo em Downloads"
            }
        }

    suspend fun compartilharArquivo(
        context: Context,
        arquivo: EntradaPastaTrabalho,
    ): Result<Unit> {
        val file =
            runCatching { garantirArquivoCompartilhavel(context, arquivo) }
                .getOrElse { return Result.failure(it) }
                ?: return Result.failure(IllegalStateException("Conteúdo indisponível para compartilhar."))
        val mime = TipoArquivoMidia.mimeResolvido(arquivo.mime, arquivo.caminho)
        return compartilharArquivoLocal(context, file, mime, nomeArquivoSeguro(arquivo.caminho))
    }

    fun compartilharArquivoLocal(
        context: Context,
        file: File,
        mime: String,
        nome: String,
    ): Result<Unit> =
        runCatching {
            val uri = uriFileProvider(context, file)
            val intent =
                Intent(Intent.ACTION_SEND).apply {
                    type = mime
                    putExtra(Intent.EXTRA_STREAM, uri)
                    putExtra(Intent.EXTRA_TITLE, nome)
                    clipData = ClipData.newRawUri(nome, uri)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
            val chooser =
                Intent.createChooser(intent, "Compartilhar $nome").apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            context.startActivity(chooser)
        }

    suspend fun abrirArquivoExterno(
        context: Context,
        arquivo: EntradaPastaTrabalho,
    ): Result<Unit> {
        val file =
            runCatching { garantirArquivoCompartilhavel(context, arquivo) }
                .getOrElse { return Result.failure(it) }
                ?: return Result.failure(IllegalStateException("Arquivo indisponível no cache local."))
        val mime = TipoArquivoMidia.mimeResolvido(arquivo.mime, arquivo.caminho)
        return abrirArquivoLocal(context, file, mime)
    }

    fun abrirArquivoLocal(
        context: Context,
        file: File,
        mime: String,
    ): Result<Unit> =
        runCatching {
            val uri = uriFileProvider(context, file)
            val intent =
                Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, mime)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            try {
                context.startActivity(intent)
            } catch (_: ActivityNotFoundException) {
                error("Nenhum aplicativo disponível para abrir este tipo de arquivo.")
            }
        }

    /**
     * Renderiza o SVG como imagem estática via `<img src="data:image/svg+xml;base64,..." />`
     * dentro de um HTML mínimo offline, impedindo execução de scripts, links e recursos externos
     * mesmo além das travas do `WebView`.
     */
    fun montarHtmlSvgSeguro(svgBruto: String, fundoHex: String, textoHex: String): String {
        val semScript =
            svgBruto.replace(Regex("""<script\b[^>]*>[\s\S]*?</script>""", RegexOption.IGNORE_CASE), "")
        val svgB64 = Base64.getEncoder().encodeToString(semScript.toByteArray(Charsets.UTF_8))
        return """
            <!doctype html>
            <html>
            <head>
              <meta charset="utf-8" />
              <meta name="viewport" content="width=device-width, initial-scale=1.0, maximum-scale=5.0, user-scalable=yes" />
              <style>
                html, body {
                  margin: 0;
                  padding: 12px;
                  background: $fundoHex;
                  color: $textoHex;
                  min-height: 100%;
                  box-sizing: border-box;
                  display: flex;
                  align-items: center;
                  justify-content: center;
                }
                img {
                  max-width: 100%;
                  height: auto;
                  display: block;
                }
              </style>
            </head>
            <body>
              <img src="data:image/svg+xml;base64,$svgB64" alt="SVG" />
            </body>
            </html>
        """.trimIndent()
    }

    private fun abrirStreamFonte(arquivo: EntradaPastaTrabalho): InputStream? {
        val local = arquivo.arquivoLocalCache
        return when {
            local != null && local.exists() -> local.inputStream()
            arquivo.dadosBytes != null -> arquivo.dadosBytes.inputStream()
            arquivo.imagem != null -> arquivo.imagem.toByteArray().inputStream()
            arquivo.conteudo.isNotEmpty() -> arquivo.conteudo.toByteArray(Charsets.UTF_8).inputStream()
            else -> null
        }
    }

    private fun estaEmPastaAutorizada(context: Context, file: File): Boolean {
        val canonico = runCatching { file.canonicalPath }.getOrNull() ?: return false
        val p0 = runCatching { File(context.cacheDir, PASTA_P0).canonicalPath }.getOrNull()
        val comp = runCatching { File(context.cacheDir, PASTA_COMPARTILHAR).canonicalPath }.getOrNull()
        return (p0 != null && canonico.startsWith("$p0${File.separator}")) ||
            (comp != null && canonico.startsWith("$comp${File.separator}"))
    }

    private fun limparAntigos(pasta: File) {
        val corte = System.currentTimeMillis() - EXPIRACAO_CACHE_MS
        pasta.listFiles()?.filter { it.isFile && it.lastModified() < corte }?.forEach { it.delete() }
    }

    private fun nomeArquivoSeguro(caminho: String): String {
        val base = caminho.substringBefore('#').substringBefore('?').substringAfterLast('/').substringAfterLast('\\')
        return base.replace(Regex("[^A-Za-z0-9._ -]"), "_").trimStart('.').ifBlank { "arquivo" }
    }
}
