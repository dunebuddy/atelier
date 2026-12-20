package br.com.atelier.companion

import br.com.atelier.companion.platform.security.AssinaturaPermissaoV2
import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AssinaturaPermissaoV2Test {
    private val sha = AssinaturaPermissaoV2.sha256Hex("psql -c 'select 1'")

    private fun base(
        request: String = "req-1",
        conversa: String = "conv-1",
        permissao: Long = 3,
        opcao: String = "allow_once",
        sha256: String = sha,
        expira: Long = 1_800_000_000,
    ) = AssinaturaPermissaoV2.bytesCanonicos(request, conversa, permissao, opcao, sha256, expira)

    @Test
    fun `e deterministico`() {
        assertArrayEquals(base(), base())
    }

    @Test
    fun `comeca pelo dominio v2 com terminador nulo`() {
        val dominio = "atelier-permissao-v2\u0000".toByteArray()
        assertArrayEquals(dominio, base().copyOfRange(0, dominio.size))
    }

    @Test
    fun `layout canonico campo a campo`() {
        fun texto(t: String) = ByteBuffer.allocate(4).putInt(t.length).array() + t.toByteArray()
        val esperado =
            "atelier-permissao-v2\u0000".toByteArray() +
                texto("req-1") +
                texto("conv-1") +
                ByteBuffer.allocate(8).putLong(3).array() +
                texto("allow_once") +
                texto(sha) +
                ByteBuffer.allocate(8).putLong(1_800_000_000).array()
        assertArrayEquals(esperado, base())
    }

    @Test
    fun `qualquer campo alterado muda o buffer assinado`() {
        val original = base()
        val variacoes =
            listOf(
                base(request = "req-2"),
                base(conversa = "conv-2"),
                base(permissao = 4),
                base(opcao = "reject_once"),
                base(sha256 = AssinaturaPermissaoV2.sha256Hex("rm -rf /")),
                base(expira = 1_800_000_001),
            )
        variacoes.forEach { assertFalse(original.contentEquals(it)) }
        assertEquals(variacoes.size, variacoes.map { it.toList() }.toSet().size)
    }

    @Test
    fun `prefixo de tamanho impede ambiguidade entre campos adjacentes`() {
        assertFalse(
            base(request = "ab", conversa = "c").contentEquals(base(request = "a", conversa = "bc"))
        )
    }

    @Test
    fun `hash do comando entra em minusculas`() {
        assertArrayEquals(base(sha256 = sha), base(sha256 = sha.uppercase()))
    }

    @Test
    fun `separacao de dominio em relacao ao v1`() {
        val v1 = "atelier-rpc-permissao-v1\u0000".toByteArray()
        assertFalse(base().copyOfRange(0, v1.size).contentEquals(v1))
    }

    @Test
    fun `sha256 do comando bate com o vetor conhecido`() {
        assertEquals(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            AssinaturaPermissaoV2.sha256Hex("abc"),
        )
        assertTrue(sha.length == 64)
    }
}
