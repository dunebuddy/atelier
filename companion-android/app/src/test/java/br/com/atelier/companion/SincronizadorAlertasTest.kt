package br.com.atelier.companion

import br.com.atelier.companion.platform.notifications.AlertaPendencia
import br.com.atelier.companion.platform.notifications.SincronizadorAlertas
import br.com.atelier.companion.platform.notifications.TipoAlerta
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SincronizadorAlertasTest {
    private val avisadas = mutableListOf<String>()
    private val canceladas = mutableListOf<String>()
    private val vistas = mutableSetOf<String>()
    private var permitido = true
    private val sincronizador =
        SincronizadorAlertas(
            { avisadas += it.eventoId; permitido },
            { canceladas += it },
            { it in vistas },
            { vistas += it },
        )

    private fun alerta(id: String) = AlertaPendencia(id, TipoAlerta.PERGUNTA, "resumo $id")

    @Test
    fun `primeira chamada so fixa a linha de base`() {
        sincronizador.sincronizar(listOf(alerta("a")), avisar = true)
        assertTrue(avisadas.isEmpty())
    }

    @Test
    fun `avisa pendencia nova uma unica vez`() {
        sincronizador.sincronizar(emptyList(), true)
        sincronizador.sincronizar(listOf(alerta("a")), true)
        sincronizador.sincronizar(listOf(alerta("a")), true)
        assertEquals(listOf("a"), avisadas)
    }

    @Test
    fun `cancela quando a pendencia some`() {
        sincronizador.sincronizar(listOf(alerta("a"), alerta("b")), true)
        sincronizador.sincronizar(listOf(alerta("b")), true)
        assertEquals(listOf("a"), canceladas)
    }

    @Test
    fun `nao avisa com o app aberto nem repete id ja notificado`() {
        sincronizador.sincronizar(emptyList(), true)
        sincronizador.sincronizar(listOf(alerta("a")), avisar = false)
        assertTrue(avisadas.isEmpty())
        vistas += "b"
        sincronizador.sincronizar(listOf(alerta("a"), alerta("b")), avisar = true)
        assertEquals(emptyList<String>(), avisadas.filter { it == "b" })
    }

    @Test
    fun `sem permissao nao marca como notificado`() {
        permitido = false
        sincronizador.sincronizar(emptyList(), true)
        sincronizador.sincronizar(listOf(alerta("a")), true)
        assertTrue("a" !in vistas)
    }
}
