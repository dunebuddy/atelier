package br.com.atelier.companion

import br.com.atelier.companion.model.NomeAgente
import br.com.atelier.companion.ui.components.BlocoMd
import br.com.atelier.companion.ui.components.MarkdownBlocos
import br.com.atelier.companion.ui.components.TrechoMd
import br.com.atelier.companion.ui.components.resumoDasAcoes
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class MarkdownEAgenteTest {
    @Test
    fun `nome do agente igual ao desktop e nunca Atelier`() {
        assertEquals("Antigravity", NomeAgente.formatar("antigravity"))
        assertEquals("Claude Code", NomeAgente.formatar("claude-code"))
        assertEquals("Claude Code", NomeAgente.formatar("claude"))
        assertEquals("Codex", NomeAgente.formatar("codex"))
        assertEquals("OpenCode", NomeAgente.formatar("opencode"))
        assertEquals("Pi", NomeAgente.formatar("pi"))
        assertEquals("Meu Agente Novo", NomeAgente.formatar("meu-agente_novo"))
        assertEquals("Agente", NomeAgente.formatar(null))
        assertEquals("Agente", NomeAgente.formatar("  "))
        assertEquals("A", NomeAgente.inicial("antigravity"))
        assertEquals("C", NomeAgente.inicial("claude-code"))
    }

    @Test
    fun `blocos de markdown`() {
        val md =
            """
            # Título
            Texto com **negrito** e `código`.
            - item um
              - sub item
            1. primeiro
            > citação
            | a | b |
            |---|---|
            | 1 | 2 |
            ```kotlin
            val x = 1
            ```
            """.trimIndent()
        val b = MarkdownBlocos.blocos(md)
        assertEquals(BlocoMd.Titulo(1, "Título"), b[0])
        assertEquals(BlocoMd.Paragrafo("Texto com **negrito** e `código`."), b[1])
        assertEquals(BlocoMd.Item("•", "item um", 0), b[2])
        assertEquals(BlocoMd.Item("•", "sub item", 1), b[3])
        assertEquals(BlocoMd.Item("1.", "primeiro", 0), b[4])
        assertEquals(BlocoMd.Citacao("citação"), b[5])
        assertEquals(BlocoMd.Tabela(listOf(listOf("a", "b"), listOf("1", "2"))), b[6])
        assertEquals(BlocoMd.Codigo("val x = 1", "kotlin"), b[7])
        assertEquals(8, b.size)
    }

    @Test
    fun `trechos em linha`() {
        val t = MarkdownBlocos.trechos("a **forte** e *leve* com `cod` e [site](https://x.com/y) fim")
        assertTrue(t.contains(TrechoMd("forte", negrito = true)))
        assertTrue(t.contains(TrechoMd("leve", italico = true)))
        assertTrue(t.contains(TrechoMd("cod", codigo = true)))
        assertTrue(t.contains(TrechoMd("site", link = "https://x.com/y")))
        assertEquals("a forte e leve com cod e site fim", t.joinToString("") { it.texto })
        // asterisco solto e snake_case não viram estilo
        assertEquals("2 * 3 = 6 e snake_case_ok", MarkdownBlocos.trechos("2 * 3 = 6 e snake_case_ok").joinToString("") { it.texto })
        assertEquals(1, MarkdownBlocos.trechos("2 * 3 = 6 e snake_case_ok").size)
    }

    @Test
    fun `resumo das acoes`() {
        assertEquals(
            "Leu 2 arquivos · Executou 1 comando · Editou 1 arquivo",
            resumoDasAcoes(listOf("Leu a", "Leu b", "Executou ls", "Editou c")),
        )
        assertEquals("1 ações", resumoDasAcoes(listOf("Buscou x")))
    }
}
