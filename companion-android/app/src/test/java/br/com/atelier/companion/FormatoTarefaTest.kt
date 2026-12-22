package br.com.atelier.companion

import br.com.atelier.companion.model.FormatoTarefa
import br.com.atelier.companion.model.FormatoTarefa.Tom
import br.com.atelier.companion.model.TarefaOrquestrador
import java.time.Instant
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class FormatoTarefaTest {
    private val base = Instant.parse("2026-12-22T13:00:00Z")

    @Test
    fun `esforco traduz os conhecidos e devolve o resto como veio`() {
        assertEquals("médio", FormatoTarefa.nomeDoEsforco("medium"))
        assertEquals("alto", FormatoTarefa.nomeDoEsforco(" HIGH "))
        assertEquals("muito alto", FormatoTarefa.nomeDoEsforco("xhigh"))
        assertEquals("muito alto", FormatoTarefa.nomeDoEsforco("extra_high"))
        assertEquals("padrão", FormatoTarefa.nomeDoEsforco("default"))
        assertEquals("turbo", FormatoTarefa.nomeDoEsforco("turbo"))
        assertEquals("", FormatoTarefa.nomeDoEsforco(null))
        assertEquals("", FormatoTarefa.nomeDoEsforco("  "))
    }

    @Test
    fun `detalhe do esforco compara pedido e aplicado`() {
        assertEquals("Esforço: alto", FormatoTarefa.detalheDoEsforco("high", "HIGH"))
        assertEquals("Esforço: médio (pedido alto)", FormatoTarefa.detalheDoEsforco("high", "medium"))
        assertEquals("Esforço pedido: baixo", FormatoTarefa.detalheDoEsforco("low", null))
        assertEquals("Esforço: médio (padrão)", FormatoTarefa.detalheDoEsforco(null, "medium"))
        assertEquals("", FormatoTarefa.detalheDoEsforco(null, ""))
    }

    @Test
    fun `rotulos de estado`() {
        assertEquals("Trabalhando", FormatoTarefa.rotuloDoEstado("rodando"))
        assertEquals("Esperando você", FormatoTarefa.rotuloDoEstado("esperando"))
        assertEquals("Na fila", FormatoTarefa.rotuloDoEstado("fila"))
        assertEquals("Na fila · mesma pasta", FormatoTarefa.rotuloDoEstado("fila", "pasta"))
        assertEquals("Na fila · limite global", FormatoTarefa.rotuloDoEstado("fila", "global"))
        assertEquals("Na fila", FormatoTarefa.rotuloDoEstado("fila", "desconhecido"))
        assertEquals("Terminou", FormatoTarefa.rotuloDoEstado("pronta"))
        assertEquals("Não conseguiu", FormatoTarefa.rotuloDoEstado("falhou"))
        assertEquals("Interrompida", FormatoTarefa.rotuloDoEstado("INTERROMPIDA"))
        assertEquals("", FormatoTarefa.rotuloDoEstado("coisa-nova"))
        assertEquals("", FormatoTarefa.rotuloDoEstado(null))
    }

    @Test
    fun `rotulo e tom do fim diferenciam agente e espera de fora`() {
        assertEquals("Terminou", FormatoTarefa.rotuloDoFim("pronta", false))
        assertEquals("Não conseguiu", FormatoTarefa.rotuloDoFim("falhou", false))
        assertEquals("Deu certo", FormatoTarefa.rotuloDoFim("ok", true))
        assertEquals("Falhou", FormatoTarefa.rotuloDoFim("falhou", true))
        assertEquals("Sem notícia", FormatoTarefa.rotuloDoFim("sem_noticia", true))
        assertEquals("Parada", FormatoTarefa.rotuloDoFim("parada", false))
        assertEquals(Tom.BOM, FormatoTarefa.tomDoFim("pronta"))
        assertEquals(Tom.BOM, FormatoTarefa.tomDoFim("ok"))
        assertEquals(Tom.RUIM, FormatoTarefa.tomDoFim("falhou"))
        assertEquals(Tom.NEUTRO, FormatoTarefa.tomDoFim("parada"))
        assertEquals(Tom.NEUTRO, FormatoTarefa.tomDoFim(null))
    }

    @Test
    fun `duracao a partir de ISO-8601`() {
        fun d(a: String, b: String) = FormatoTarefa.duracao(a, b, base)
        assertEquals("menos de 1 min", d("2026-12-22T10:00:00-03:00", "2026-12-22T10:00:30-03:00"))
        assertEquals("2 min", d("2026-12-22T10:00:00-03:00", "2026-12-22T10:02:00-03:00"))
        assertEquals("1 h 05 min", d("2026-12-22T10:00:00-03:00", "2026-12-22T11:05:00-03:00"))
        assertEquals("2 h 00 min", d("2026-12-22T10:00:00Z", "2026-12-22T12:00:00Z"))
        // sem fim, conta até "agora"
        assertEquals("10 min", FormatoTarefa.duracao("2026-12-22T12:50:00Z", null, base))
        // fim antes do início não fica negativo
        assertEquals("menos de 1 min", d("2026-12-22T11:00:00Z", "2026-12-22T10:00:00Z"))
    }

    @Test
    fun `tempo relativo`() {
        fun r(iso: String) = FormatoTarefa.tempoRelativo(iso, base)
        assertEquals("agora", r("2026-12-22T12:59:30Z"))
        assertEquals("há 5 min", r("2026-12-22T12:55:00Z"))
        assertEquals("há 2 h", r("2026-12-22T11:00:00Z"))
        assertEquals("há 3 d", r("2026-12-19T13:00:00Z"))
        assertEquals("agora", r("2026-12-22T14:00:00Z")) // futuro (relógio torto) não quebra
    }

    @Test
    fun `hora local no fuso informado`() {
        assertEquals("10:30", FormatoTarefa.hora("2026-12-22T10:30:00-03:00", ZoneId.of("America/Sao_Paulo")))
        assertEquals("13:30", FormatoTarefa.hora("2026-12-22T10:30:00-03:00", ZoneId.of("UTC")))
    }

    @Test
    fun `entradas invalidas nunca lancam`() {
        val ruins = listOf(null, "", "   ", "ontem", "2026-13-45T99:99", "12345", "2026-12-22", "null")
        for (x in ruins) {
            assertNull("instante($x)", FormatoTarefa.instante(x))
            assertEquals("", FormatoTarefa.duracao(x))
            assertEquals("", FormatoTarefa.tempoRelativo(x))
            assertEquals("", FormatoTarefa.hora(x))
            assertNull(FormatoTarefa.segundos(x, x))
        }
        // início válido com fim inválido usa agora
        assertEquals("10 min", FormatoTarefa.duracao("2026-12-22T12:50:00Z", "lixo", base))
        assertNotNull(FormatoTarefa.instante("2026-12-22T12:50:00Z"))
        assertNotNull(FormatoTarefa.instante("2026-12-22T12:50:00.123456-03:00"))
    }

    @Test
    fun `link so http e https`() {
        assertEquals("https://github.com/x", FormatoTarefa.linkSeguro(" https://github.com/x "))
        assertEquals("http://x", FormatoTarefa.linkSeguro("http://x"))
        assertNull(FormatoTarefa.linkSeguro("javascript:alert(1)"))
        assertNull(FormatoTarefa.linkSeguro("file:///etc/passwd"))
        assertNull(FormatoTarefa.linkSeguro(""))
        assertNull(FormatoTarefa.linkSeguro(null))
    }

    @Test
    fun `texto do vigia`() {
        assertEquals("Vigiando CI", FormatoTarefa.textoDoVigia(true, null))
        assertEquals("Vigiando CI · 2 de 3 jobs", FormatoTarefa.textoDoVigia(true, "2 de 3 jobs"))
        assertEquals("Acompanhando CI", FormatoTarefa.textoDoVigia(true, "Acompanhando CI"))
        assertEquals("Vigiando PR #2", FormatoTarefa.textoDoVigia(true, "Vigiando PR #2"))
        assertEquals("Aguardando de fora", FormatoTarefa.textoDoVigia(false, null))
        assertEquals("deploy rodando", FormatoTarefa.textoDoVigia(false, "deploy rodando"))
    }

    @Test
    fun `modelo antigo continua valendo com os quatro primeiros parametros`() {
        val rodando = TarefaOrquestrador("a", "b")
        assertEquals("rodando", rodando.estado)
        assertEquals("esperando", TarefaOrquestrador("a", "b", esperaExterna = true).estado)
        assertEquals("pronta", TarefaOrquestrador("a", "b", concluida = true).estado)
        assertNull(rodando.agente)
        assertEquals(false, rodando.ehEsperaDeFora)
    }
}
