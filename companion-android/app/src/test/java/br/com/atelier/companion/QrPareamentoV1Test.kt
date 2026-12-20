package br.com.atelier.companion

import br.com.atelier.companion.platform.network.TipoEndereco
import br.com.atelier.companion.platform.qr.QrPareamentoV1
import br.com.atelier.companion.platform.qr.ResultadoQr
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class QrPareamentoV1Test {
    private val fp = "ab".repeat(32)
    private val token = "0f".repeat(32)

    private fun json(
        v: String = "1",
        fpSha: String = "\"$fp\"",
        tok: String = "\"$token\"",
        enderecos: String = "[\"192.168.0.10:7777\", \"100.101.102.103:7777\"]",
    ) = """{"v":$v,"fp_sha256":$fpSha,"token":$tok,"enderecos":$enderecos}"""

    private fun valido(texto: String) = (QrPareamentoV1.interpretar(texto) as ResultadoQr.Valido).qr

    private fun motivo(texto: String) =
        (QrPareamentoV1.interpretar(texto) as ResultadoQr.Invalido).motivo

    @Test
    fun `aceita QR valido com LAN e Tailscale`() {
        val qr = valido(json())
        assertEquals(fp, qr.fpSha256)
        assertEquals(listOf(TipoEndereco.LAN, TipoEndereco.TAILSCALE), qr.enderecos.map { it.tipo })
        assertEquals(7777, qr.enderecos[0].porta)
    }

    @Test
    fun `LAN vem antes de Tailscale na ordem de tentativa`() {
        val qr = valido(json(enderecos = "[\"100.64.0.5:1\", \"10.0.0.2:1\"]"))
        assertEquals(listOf(TipoEndereco.LAN, TipoEndereco.TAILSCALE), qr.enderecosPreferidos.map { it.tipo })
    }

    @Test
    fun `classifica faixas e nomes`() {
        val qr =
            valido(
                json(
                    enderecos =
                        "[\"100.64.0.1:1\",\"100.127.255.254:1\",\"100.128.0.1:1\",\"100.63.0.1:1\"," +
                            "\"172.16.0.1:1\",\"172.32.0.1:1\",\"192.168.1.1:1\",\"meu-pc.tail1234.ts.net:443\"," +
                            "\"[fd7a:115c:a1e0::1]:1\",\"[fe80::1]:1\"]"
                )
            )
        assertEquals(
            listOf(
                TipoEndereco.TAILSCALE,
                TipoEndereco.TAILSCALE,
                TipoEndereco.OUTRO,
                TipoEndereco.OUTRO,
                TipoEndereco.LAN,
                TipoEndereco.OUTRO,
                TipoEndereco.LAN,
                TipoEndereco.TAILSCALE,
                TipoEndereco.TAILSCALE,
                TipoEndereco.LAN,
            ),
            qr.enderecos.map { it.tipo },
        )
    }

    @Test
    fun `rejeita versao desconhecida ou ausente`() {
        assertTrue(motivo(json(v = "2")).contains("Versão"))
        assertTrue(motivo(json(v = "\"1\"")).contains("Versão"))
        assertTrue(motivo("""{"fp_sha256":"$fp","token":"$token","enderecos":["10.0.0.1:1"]}""").contains("Versão"))
    }

    @Test
    fun `rejeita fingerprint curto ou nao hexadecimal`() {
        assertTrue(motivo(json(fpSha = "\"abcd\"")).contains("fp_sha256"))
        assertTrue(motivo(json(fpSha = "\"${"zz".repeat(32)}\"")).contains("fp_sha256"))
        assertTrue(motivo(json(fpSha = "\"${"ab".repeat(33)}\"")).contains("fp_sha256"))
        assertTrue(motivo(json(fpSha = "null")).contains("fp_sha256"))
    }

    @Test
    fun `rejeita token vazio ou fora do formato`() {
        assertTrue(motivo(json(tok = "\"\"")).contains("Token"))
        assertTrue(motivo(json(tok = "\"   \"")).contains("Token"))
        assertTrue(motivo(json(tok = "\"curto\"")).contains("Token"))
    }

    @Test
    fun `rejeita lista de enderecos vazia ou ausente`() {
        assertTrue(motivo(json(enderecos = "[]")).contains("endereço"))
        assertTrue(motivo("""{"v":1,"fp_sha256":"$fp","token":"$token"}""").contains("endereço"))
    }

    @Test
    fun `rejeita enderecos invalidos`() {
        listOf("sem-porta", "10.0.0.1:0", "10.0.0.1:70000", "10.0.0.1:abc", "999.1.1.1:80", ":80", "[::1]", "a b:80")
            .forEach { ruim ->
                assertTrue(ruim, motivo(json(enderecos = "[\"$ruim\"]")).contains("Endereço inválido"))
            }
        assertTrue(motivo(json(enderecos = "[\"10.0.0.1:80\", 5]")).contains("Endereço inválido"))
    }

    @Test
    fun `rejeita texto que nao e JSON`() {
        assertTrue(motivo("não sou json").contains("QR"))
        assertTrue(motivo("").contains("QR"))
    }
}
