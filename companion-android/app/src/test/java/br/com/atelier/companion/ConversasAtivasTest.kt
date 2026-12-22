package br.com.atelier.companion

import br.com.atelier.companion.data.wire.CodecQuadrosRpc
import br.com.atelier.companion.data.wire.ConversaResumoWire
import br.com.atelier.companion.data.wire.QuadroRpc
import br.com.atelier.companion.model.CapacidadesConversa
import br.com.atelier.companion.model.ConversaResumo
import br.com.atelier.companion.ui.components.detalheDaConversa
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Gaveta: conversas ativas reais (todas as dos workspaces ligados no PC) e agente da conversa. */
class ConversasAtivasTest {
    private fun wire(uuid: String, aberta: Boolean = true, agente: String? = null) =
        ConversaResumoWire(uuid, "T $uuid", "dev", 1, CapacidadesConversa(), aberta = aberta, agente = agente)

    private fun roundtrip(w: ConversaResumoWire): QuadroRpc.ConversaListarResp =
        CodecQuadrosRpc.desserializar(
            CodecQuadrosRpc.serializar(QuadroRpc.ConversaListarResp("r", true, listOf(w)))
        ) as QuadroRpc.ConversaListarResp

    @Test
    fun `aberta e agente vao e voltam pelo fio`() {
        val m = roundtrip(wire("c1", aberta = false, agente = "antigravity")).conversas.single().paraModelo()
        assertFalse(m.aberta)
        assertEquals("antigravity", m.agente)
    }

    @Test
    fun `sem aberta nem agente no JSON assume aberta e agente nulo`() {
        val json = JSONObject(CodecQuadrosRpc.serializar(QuadroRpc.ConversaListarResp("r", true, listOf(wire("c1")))))
        val item = json.getJSONArray("conversas").getJSONObject(0)
        item.remove("aberta")
        item.remove("agente")
        val m = (CodecQuadrosRpc.desserializar(json.toString()) as QuadroRpc.ConversaListarResp)
            .conversas.single().paraModelo()
        assertTrue(m.aberta)
        assertNull(m.agente)
    }

    @Test
    fun `ativa e aberta ou em andamento`() {
        fun c(aberta: Boolean, andando: Boolean) =
            ConversaResumo("x", "t", "d", CapacidadesConversa(), emAndamento = andando, aberta = aberta)
        assertTrue(c(aberta = true, andando = false).ativa)
        assertTrue(c(aberta = false, andando = true).ativa)
        assertFalse(c(aberta = false, andando = false).ativa)
    }

    @Test
    fun `subtitulo mostra o agente real e o estado`() {
        val base = ConversaResumo("x", "t", "d", CapacidadesConversa(), agente = "antigravity")
        assertEquals("Antigravity · respondendo", detalheDaConversa(base.copy(emAndamento = true), false))
        assertEquals("Antigravity · aguardando você", detalheDaConversa(base, true))
        assertEquals("Antigravity · ativa", detalheDaConversa(base, false))
        assertEquals("ativa", detalheDaConversa(base.copy(agente = null), false))
    }
}
