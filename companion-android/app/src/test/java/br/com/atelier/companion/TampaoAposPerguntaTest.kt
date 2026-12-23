package br.com.atelier.companion

import br.com.atelier.companion.data.wire.ProjecaoConversa
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Paridade do #141 com o Desktop (`tampaoAposPergunta` em `Conversa.tsx`): o texto-tampão que alguns modelos devolvem logo
 * depois de um cartão de pergunta ou formulário (`[nada a dizer]`, `blank`, `.`, `…`, `-`, `—`) não aparece no card do turno.
 */
class TampaoAposPerguntaTest {
    private val conv = "conv-141"

    private fun projetar(vararg eventos: String): List<br.com.atelier.companion.model.EventoConversa> =
        ProjecaoConversa.projetar(conv, eventos.map { JSONObject(it) })

    private val usuario = """{"tipo":"usuario","texto":"decide por mim"}"""
    private val pergunta = """{"tipo":"pergunta","agente":"antigravity","spec":{"pergunta":"Qual?"},"resposta":"A"}"""
    private fun texto(t: String) = """{"tipo":"texto","agente":"antigravity","texto":${JSONObject.quote(t)}}"""

    @Test
    fun `reconhece cada texto-tampao e so eles`() {
        for (t in listOf("[nada a dizer]", " blank ", "BLANK", ".", "…", "...", "-", "—", "", "  ")) {
            assertTrue("'$t' é tampão", ProjecaoConversa.tampaoAposPergunta(t))
        }
        for (t in listOf("Feito.", "ok", "[nada a dizer] mas fiz", "a-b", "..?")) {
            assertFalse("'$t' não é tampão", ProjecaoConversa.tampaoAposPergunta(t))
        }
    }

    @Test
    fun `tampao logo depois do cartao de pergunta some do turno`() {
        for (t in listOf("[nada a dizer]", "blank", ".", "…", "-", "—")) {
            val msgs = projetar(usuario, texto("Vou perguntar."), pergunta, texto(t))
            assertEquals("tampão '$t'", "Vou perguntar.\n\nQual?\n→ A", msgs.last().texto)
        }
    }

    @Test
    fun `tampao depois de formulario tambem some, mesmo com pensamento no meio`() {
        val formulario = """{"tipo":"formulario","agente":"antigravity"}"""
        val pensamento = """{"tipo":"pensamento","texto":"hum"}"""
        val msgs = projetar(usuario, texto("Preencha."), formulario, pensamento, texto("[nada a dizer]"))
        assertEquals("Preencha.", msgs.last().texto)
    }

    @Test
    fun `texto de verdade depois da pergunta continua aparecendo`() {
        val msgs = projetar(usuario, pergunta, texto("Segui pela opção A."))
        assertTrue(msgs.last().texto.contains("Segui pela opção A."))
    }

    @Test
    fun `tampao que nao vem logo depois da pergunta nao e escondido`() {
        val ferramenta = """{"tipo":"ferramenta","agente":"antigravity","titulo":"ls","kind":"execute"}"""
        // outra ação entre a pergunta e o texto: não é o tampão da API
        val comAcao = projetar(usuario, pergunta, ferramenta, texto("blank"))
        assertTrue(comAcao.last().texto.contains("blank"))
        // sem pergunta nenhuma antes
        val solto = projetar(usuario, texto("blank"))
        assertEquals("blank", solto.last().texto)
        // só o primeiro tampão logo após o cartão é escondido (como no Desktop)
        val dois = projetar(usuario, pergunta, texto("."), texto("-"))
        assertTrue(dois.last().texto.contains("-"))
        assertFalse(dois.last().texto.contains("."))
    }

    @Test
    fun `tampao depois de uma pergunta sozinha deixa o turno so com o cartao`() {
        val msgs = projetar(usuario, pergunta, texto("[nada a dizer]"))
        assertEquals(2, msgs.size)
        assertEquals("Qual?\n→ A", msgs.last().texto)
        assertEquals(false, msgs.last().texto.contains("nada a dizer"))
    }
}
