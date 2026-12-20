package br.com.atelier.companion

import br.com.atelier.companion.platform.network.BackoffReconexao
import br.com.atelier.companion.platform.network.EnderecoRede
import br.com.atelier.companion.platform.network.PoliticaRota
import br.com.atelier.companion.platform.network.RotaRede
import br.com.atelier.companion.platform.network.TipoEndereco
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class BackoffReconexaoTest {
    private fun semJitter() = BackoffReconexao(sorteio = { 0.0 })

    @Test
    fun `progressao exponencial ate o teto de 60s`() {
        val backoff = semJitter()
        val atrasos = List(9) { backoff.proximo() }
        assertEquals(listOf(1_000L, 2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000, 60_000), atrasos)
    }

    @Test
    fun `reiniciar volta para 1s`() {
        val backoff = semJitter()
        repeat(5) { backoff.proximo() }
        backoff.reiniciar()
        assertEquals(0, backoff.tentativa)
        assertEquals(1_000L, backoff.proximo())
        assertEquals(2_000L, backoff.proximo())
    }

    @Test
    fun `jitter so encurta e nunca passa do teto`() {
        val maximo = BackoffReconexao(sorteio = { 1.0 })
        repeat(40) {
            val base = maximo.atrasoBase(maximo.tentativa)
            val atraso = maximo.proximo()
            assertTrue(atraso in (base * 3 / 4)..base)
            assertTrue(atraso <= 60_000)
        }
    }

    @Test
    fun `muitas tentativas nao estouram`() {
        val backoff = semJitter()
        repeat(200) { assertTrue(backoff.proximo() in 1..60_000) }
    }

    @Test
    fun `LAN prevalece sobre Tailscale quando ha Wi-Fi`() {
        assertEquals(RotaRede.LAN, RotaRede.classificar(wifiOuEthernet = true, vpn = true))
        assertEquals(RotaRede.LAN, RotaRede.classificar(wifiOuEthernet = true, vpn = false))
        assertEquals(RotaRede.TAILSCALE, RotaRede.classificar(wifiOuEthernet = false, vpn = true))
        assertEquals(RotaRede.NENHUMA, RotaRede.classificar(wifiOuEthernet = false, vpn = false))
    }

    @Test
    fun `politica ordena enderecos conforme a rota`() {
        val lan = EnderecoRede("192.168.0.2", 1, TipoEndereco.LAN)
        val ts = EnderecoRede("100.64.0.2", 1, TipoEndereco.TAILSCALE)
        val outro = EnderecoRede("8.8.8.8", 1, TipoEndereco.OUTRO)
        val todos = listOf(outro, ts, lan)
        assertEquals(listOf(lan, ts, outro), PoliticaRota.ordenar(todos))
        assertEquals(listOf(lan, ts, outro), PoliticaRota.ordenar(todos, RotaRede.LAN))
        assertEquals(listOf(ts, lan, outro), PoliticaRota.ordenar(todos, RotaRede.TAILSCALE))
    }
}
