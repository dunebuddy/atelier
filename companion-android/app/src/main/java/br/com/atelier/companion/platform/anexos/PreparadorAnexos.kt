package br.com.atelier.companion.platform.anexos

import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.OpenableColumns
import br.com.atelier.companion.model.AnexoRascunho
import br.com.atelier.companion.model.validarTamanhoAnexo
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.security.MessageDigest
import java.util.UUID
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive

/** Chamado em IO pela sessão. Os nomes do provedor servem apenas como metadados de envio. */
internal class PreparadorAnexos(contexto: Context) {
    private val resolver = contexto.contentResolver
    private val capturas = File(contexto.cacheDir, "anexos_captura")
    private val staging = File(contexto.cacheDir, "anexos_staging")

    fun criarCaptura(): File {
        capturas.mkdirs()
        return File.createTempFile("foto-", ".jpg", capturas)
    }

    suspend fun prepararCaptura(captura: File): AnexoRascunho =
        try {
            val nome = "${captura.nameWithoutExtension}.jpg"
            preparar(nome) { destino ->
                salvarJpeg(ImageDecoder.createSource(captura), destino, LADO_FOTO, 85)
                metadadosJpeg(nome, destino)
            }
        } finally {
            captura.delete()
        }

    suspend fun prepararUri(uri: Uri, galeria: Boolean): AnexoRascunho {
        val (nome, tamanho) = dadosDoProvedor(uri)
        val mime = resolver.getType(uri)?.substringBefore(';')?.trim()?.lowercase()
        val fonte = ImageDecoder.createSource(resolver, uri)
        return preparar(nome) { destino ->
            val info = if (galeria) dimensoesImagem(fonte) else null
            val jpeg = info != null && (
                info.mime !in MIMES_IMAGEM || maxOf(info.largura, info.altura) > LADO_FOTO ||
                    (tamanho ?: 0L) > LIMIAR_GALERIA
            )
            if (jpeg) {
                salvarJpeg(fonte, destino, LADO_FOTO, 85)
                metadadosJpeg(nome, destino)
            } else {
                tamanho?.let { validarTamanhoAnexo(it, nome) }
                val (bytes, hash) = abrir(uri).use { entrada ->
                    destino.outputStream().use { saida -> copiarComHash(entrada, nome, saida) }
                }
                if (galeria && bytes > LIMIAR_GALERIA) {
                    // Alguns provedores só informam o tamanho quando o arquivo já foi lido.
                    val convertido = File.createTempFile("normalizado-", ".jpg", staging)
                    try {
                        salvarJpeg(ImageDecoder.createSource(destino), convertido, LADO_FOTO, 85)
                        check(convertido.renameTo(destino)) { "Não foi possível preparar $nome." }
                    } finally {
                        convertido.delete()
                    }
                    metadadosJpeg(nome, destino)
                } else {
                    val mimeFinal = info?.mime ?: mime
                    Conteudo(nome, mimeFinal, bytes, hash, mimeFinal in MIMES_IMAGEM)
                }
            }
        }
    }

    fun limparSobras() {
        val corte = System.currentTimeMillis() - 24 * 60 * 60 * 1000L
        for (pasta in listOf(capturas, staging)) {
            pasta.listFiles()?.filter { it.isFile && it.lastModified() < corte }?.forEach { it.delete() }
        }
    }

    private data class Conteudo(
        val nome: String,
        val mime: String?,
        val bytes: Long,
        val hash: String,
        val imagem: Boolean,
    )

    private suspend fun preparar(
        nome: String,
        gravar: suspend (File) -> Conteudo,
    ): AnexoRascunho {
        staging.mkdirs()
        val id = UUID.randomUUID().toString()
        val destino = File(staging, "$id.anexo")
        val miniatura = File(staging, "$id.jpg")
        try {
            val dados = gravar(destino)
            val temMiniatura = dados.imagem && runCatching {
                salvarJpeg(ImageDecoder.createSource(destino), miniatura, LADO_MINIATURA, 75)
            }.isSuccess
            if (!temMiniatura) miniatura.delete()
            currentCoroutineContext().ensureActive()
            return AnexoRascunho(
                id, dados.nome, dados.mime, dados.bytes, dados.hash, dados.imagem, destino,
                miniatura.takeIf { temMiniatura },
            )
        } catch (e: Exception) {
            destino.delete()
            miniatura.delete()
            if (e is CancellationException || e is IllegalArgumentException) throw e
            throw IllegalStateException("Não foi possível preparar $nome.", e)
        }
    }

    private fun abrir(uri: Uri): InputStream =
        resolver.openInputStream(uri) ?: error("Não foi possível abrir o anexo.")

    private fun dadosDoProvedor(uri: Uri): Pair<String, Long?> {
        val colunas = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        return resolver.query(uri, colunas, null, null, null)?.use { cursor ->
            if (!cursor.moveToFirst()) return@use null
            val nome = cursor.getColumnIndex(colunas[0]).takeIf { it >= 0 }?.let(cursor::getString)
            val tamanho = cursor.getColumnIndex(colunas[1]).takeIf { it >= 0 && !cursor.isNull(it) }
                ?.let(cursor::getLong)?.takeIf { it >= 0L }
            (nome?.takeIf { it.isNotBlank() } ?: "anexo") to tamanho
        } ?: ("anexo" to null)
    }

    private suspend fun metadadosJpeg(nome: String, destino: File): Conteudo {
        val nomeJpeg = nome.substringBeforeLast('.').ifBlank { "foto" } + ".jpg"
        val (bytes, hash) = destino.inputStream().use { copiarComHash(it, nomeJpeg, null) }
        return Conteudo(nomeJpeg, "image/jpeg", bytes, hash, imagem = true)
    }

    private data class Dimensoes(val largura: Int, val altura: Int, val mime: String)

    private fun dimensoesImagem(fonte: ImageDecoder.Source): Dimensoes {
        // Decodifica só um pixel para consultar dimensões e tipo sem alocar a imagem original.
        lateinit var dimensoes: Dimensoes
        val pixel = ImageDecoder.decodeBitmap(fonte) { decoder, info, _ ->
            dimensoes = Dimensoes(info.size.width, info.size.height, info.mimeType)
            decoder.setTargetSize(1, 1)
        }
        pixel.recycle()
        return dimensoes
    }

    private fun salvarJpeg(fonte: ImageDecoder.Source, destino: File, limite: Int, qualidade: Int) {
        // O ImageDecoder aplica a orientação do EXIF antes de entregar o bitmap.
        val bitmap = ImageDecoder.decodeBitmap(fonte) { decoder, info, _ ->
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
            val lado = maxOf(info.size.width, info.size.height)
            if (lado > limite) {
                decoder.setTargetSize(
                    (info.size.width.toLong() * limite / lado).toInt().coerceAtLeast(1),
                    (info.size.height.toLong() * limite / lado).toInt().coerceAtLeast(1),
                )
            }
        }
        try {
            destino.outputStream().use {
                check(bitmap.compress(Bitmap.CompressFormat.JPEG, qualidade, it))
            }
        } finally {
            bitmap.recycle()
        }
    }

    private companion object {
        const val LADO_FOTO = 2048
        const val LADO_MINIATURA = 256
        const val LIMIAR_GALERIA = 10 * 1024 * 1024L
        val MIMES_IMAGEM = setOf("image/png", "image/jpeg", "image/gif", "image/webp")
    }
}

internal suspend fun copiarComHash(
    entrada: InputStream,
    nome: String,
    saida: OutputStream?,
): Pair<Long, String> {
    val hash = MessageDigest.getInstance("SHA-256")
    val buffer = ByteArray(64 * 1024)
    var total = 0L
    while (true) {
        currentCoroutineContext().ensureActive()
        val lidos = entrada.read(buffer)
        if (lidos < 0) break
        total += lidos
        validarTamanhoAnexo(total, nome)
        saida?.write(buffer, 0, lidos)
        hash.update(buffer, 0, lidos)
    }
    validarTamanhoAnexo(total, nome)
    return total to hash.digest().joinToString("") { "%02x".format(it) }
}
