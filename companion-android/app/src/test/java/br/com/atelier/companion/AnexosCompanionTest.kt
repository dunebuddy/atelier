package br.com.atelier.companion

import br.com.atelier.companion.data.wire.AcaoConversaWire
import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.model.formatarTamanhoAnexo
import br.com.atelier.companion.model.validarQuantidadeAnexos
import br.com.atelier.companion.model.validarTamanhoAnexo
import br.com.atelier.companion.platform.anexos.copiarComHash
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import kotlinx.coroutines.runBlocking
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class AnexosCompanionTest {
    @Test
    fun `codec preserva legenda vazia, ordem dos anexos e referencias vazias`() {
        val quadro = QuadroRpc.ConversaCmd(
            "envio", "workspace", "conversa", 7L,
            AcaoConversaWire.Enviar("", listOf("upload-b", "upload-a")),
        )
        val json = CodecQuadrosRpc.serializar(quadro)
        val acao = JSONObject(json).getJSONObject("acao")
        assertEquals("enviar", acao.getString("acao"))
        assertEquals("", acao.getString("texto"))
        assertEquals("upload-b", acao.getJSONArray("anexos_uuids").getString(0))
        assertEquals("upload-a", acao.getJSONArray("anexos_uuids").getString(1))
        assertEquals(0, acao.getJSONArray("referencias").length())
        assertEquals(quadro, CodecQuadrosRpc.desserializar(json))
    }

    @Test
    fun `limites aceitam 64 MiB e dez anexos e recusam o primeiro valor acima`() {
        validarTamanhoAnexo(67_108_864L, "foto.jpg")
        validarQuantidadeAnexos(10)
        assertEquals(
            "foto.jpg ultrapassa o limite de 64 MiB por anexo.",
            assertThrows(IllegalArgumentException::class.java) { validarTamanhoAnexo(67_108_865L, "foto.jpg") }.message,
        )
        assertEquals(
            "Você pode enviar até 10 anexos por mensagem.",
            assertThrows(IllegalArgumentException::class.java) { validarQuantidadeAnexos(11) }.message,
        )
    }

    @Test
    fun `copia em streaming preserva bytes e hash e para antes de ler todo arquivo grande`() = runBlocking {
        val original = byteArrayOf(97, 98, 99)
        val copia = ByteArrayOutputStream()
        val (bytes, sha) = copiarComHash(original.inputStream(), "arquivo.txt", copia)
        assertArrayEquals(original, copia.toByteArray())
        assertEquals(3L, bytes)
        assertEquals("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", sha)

        val disponivel = 70 * 1024 * 1024L
        var lidos = 0L
        var escritos = 0L
        val entrada = object : InputStream() {
            override fun read(): Int = error("A cópia deve ler em blocos.")
            override fun read(destino: ByteArray, offset: Int, tamanho: Int): Int {
                val bloco = minOf(tamanho.toLong(), disponivel - lidos).toInt()
                if (bloco == 0) return -1
                lidos += bloco
                return bloco
            }
        }
        val saida = object : OutputStream() {
            override fun write(byte: Int) = error("A cópia deve escrever em blocos.")
            override fun write(origem: ByteArray, offset: Int, tamanho: Int) {
                escritos += tamanho
            }
        }
        val e = runCatching { copiarComHash(entrada, "grande.bin", saida) }.exceptionOrNull()
        assertTrue(e is IllegalArgumentException)
        assertEquals(67_108_864L, escritos)
        assertTrue(lidos < disponivel)
    }

    @Test
    fun `tamanho usa unidades binarias e virgula decimal em portugues`() {
        assertEquals("12 B", formatarTamanhoAnexo(12))
        assertEquals("1,5 KiB", formatarTamanhoAnexo(1536))
        assertEquals("2 MiB", formatarTamanhoAnexo(2_097_152L))
        assertEquals("64 MiB", formatarTamanhoAnexo(67_108_864L))
    }
}
