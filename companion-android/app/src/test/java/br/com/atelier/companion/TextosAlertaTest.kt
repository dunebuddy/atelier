package br.com.atelier.companion

import br.com.atelier.companion.platform.notifications.TipoAlerta
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TextosAlertaTest {
    @Test
    fun `texto publico da pergunta e o generico combinado`() {
        assertEquals("Atelier · Um agente precisa da sua resposta", TipoAlerta.PERGUNTA.textoPublico)
    }

    @Test
    fun `textos publicos sao genericos e distintos`() {
        val publicos = TipoAlerta.entries.map { it.textoPublico }
        assertEquals(publicos.size, publicos.toSet().size)
        publicos.forEach {
            assertTrue(it, it.startsWith("Atelier · "))
            assertTrue(it, it.length < 60)
        }
    }
}
