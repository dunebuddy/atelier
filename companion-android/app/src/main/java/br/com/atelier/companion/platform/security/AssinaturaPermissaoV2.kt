package br.com.atelier.companion.platform.security

import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.security.MessageDigest

/**
 * Bytes canônicos cobertos pela assinatura `assinatura_permissao_v2`.
 *
 * Mesmo layout de `bytes_para_assinar_permissao` (core/src/rede/rpc.rs), com o domínio v2:
 * domínio, `request_uuid`, `conversa_uuid`, `permissao_id` (i64 BE), `opcao`,
 * `sha256_comando` em minúsculas e `expira_em` (i64 BE). Textos levam prefixo de tamanho u32 BE.
 */
object AssinaturaPermissaoV2 {
    private val DOMINIO = "atelier-permissao-v2\u0000".toByteArray(Charsets.UTF_8)

    fun bytesCanonicos(
        requestUuid: String,
        conversaUuid: String,
        permissaoId: Long,
        opcao: String,
        sha256Comando: String,
        expiraEm: Long,
    ): ByteArray {
        val saida = ByteArrayOutputStream()
        saida.write(DOMINIO)
        escreverTexto(saida, requestUuid)
        escreverTexto(saida, conversaUuid)
        saida.write(ByteBuffer.allocate(8).putLong(permissaoId).array())
        escreverTexto(saida, opcao)
        escreverTexto(saida, sha256Comando.lowercase())
        saida.write(ByteBuffer.allocate(8).putLong(expiraEm).array())
        return saida.toByteArray()
    }

    fun sha256Hex(comando: String): String =
        MessageDigest.getInstance("SHA-256").digest(comando.toByteArray(Charsets.UTF_8)).joinToString("") {
            "%02x".format(it)
        }

    private fun escreverTexto(saida: ByteArrayOutputStream, texto: String) {
        val bytes = texto.toByteArray(Charsets.UTF_8)
        saida.write(ByteBuffer.allocate(4).putInt(bytes.size).array())
        saida.write(bytes)
    }
}
