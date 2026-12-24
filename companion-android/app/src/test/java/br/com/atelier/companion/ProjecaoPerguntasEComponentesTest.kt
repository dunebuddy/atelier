package br.com.atelier.companion

import br.com.atelier.companion.data.wire.ProjecaoConversa
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** `perguntar({ perguntas: [...] })` e eventos `componente` (ferramenta `mostrar`) no celular: nada some em silêncio. */
class ProjecaoPerguntasEComponentesTest {
    private val conv = "conv-comp"
    private val usuario = """{"tipo":"usuario","texto":"mostra aí"}"""

    private fun projetar(vararg eventos: String) = ProjecaoConversa.projetar(conv, eventos.map { JSONObject(it) })

    private fun componente(codigo: String, titulo: String? = null, extra: String = ""): String =
        """{"tipo":"componente","agente":"claude","cid":1,"spec":{"tipo":"openui","codigo":${JSONObject.quote(codigo)},"titulo":${
            if (titulo == null) "null" else JSONObject.quote(titulo)
        }}$extra}"""

    // ---- perguntas múltiplas ----

    @Test
    fun `varias perguntas expoem todas as sub-perguntas e opcoes no cartao`() {
        val ev = """{"tipo":"pergunta","agente":"claude","resposta":null,"spec":{
            "pergunta":"Sigo?\nQuando\nObs.","detalhe":"Contexto",
            "perguntas":[
              {"pergunta":"Sigo?","opcoes":["Sim","Não"],"livre":false,"opcional":false},
              {"pergunta":"Quando","opcoes":[{"rotulo":"Hoje"},{"nome":"Amanhã"}],"livre":false},
              {"pergunta":"Obs.","opcoes":[],"livre":true,"opcional":true}]}}"""
        val (i, c) = ProjecaoConversa.perguntaAberta(conv, listOf(JSONObject(usuario), JSONObject(ev)))!!
        assertEquals(1, i)
        assertTrue(c.textoLivre)
        val detalhe = c.detalhe!!
        assertTrue(detalhe, detalhe.startsWith("Contexto"))
        assertTrue(detalhe, detalhe.contains("1. Sigo? (Sim · Não)"))
        assertTrue(detalhe, detalhe.contains("2. Quando (Hoje · Amanhã)"))
        assertTrue(detalhe, detalhe.contains("3. Obs."))
        assertEquals("3 perguntas do agente", c.titulo)
    }

    @Test
    fun `uma pergunta em perguntas usa a pergunta e as opcoes dela`() {
        val ev = """{"tipo":"pergunta","resposta":null,"spec":{"perguntas":[{"pergunta":"Qual?","opcoes":["X","Y"],"livre":false}]}}"""
        val c = ProjecaoConversa.perguntaAberta(conv, listOf(JSONObject(ev)))!!.second
        assertEquals("Qual?", c.titulo)
        assertEquals(listOf("X", "Y"), c.opcoes)
        assertFalse(c.textoLivre)
    }

    @Test
    fun `opcoes como strings ou objetos nunca se perdem`() {
        val ev = """{"tipo":"pergunta","resposta":null,"spec":{"pergunta":"Q?","opcoes":["a",{"rotulo":"b","descricao":"d"},{"label":"c"}]}}"""
        assertEquals(listOf("a", "b", "c"), ProjecaoConversa.perguntaAberta(conv, listOf(JSONObject(ev)))!!.second.opcoes)
    }

    // ---- componente ----

    @Test
    fun `componente com CardHeader e Compare vira resumo legivel e avisa que e interativo`() {
        val codigo = """
            root = Card([cab, cmp])
            cab = CardHeader("Três caminhos", "Escolha um")
            cmp = Compare([a, b], "Opções")
            a = CompareOption("Nuvem", "Rápido", ["barato"], ["lock-in"], true)
            b = CompareOption("Git", "Simples")
        """.trimIndent()
        val msgs = projetar(usuario, componente(codigo))
        val t = msgs.last().texto
        assertEquals("claude", msgs.last().agente)
        assertTrue(t, t.contains("Mostrou: Três caminhos"))
        assertTrue(t, t.contains("Escolha um"))
        assertTrue(t, t.contains("Nuvem · Git"))
        assertTrue(t, t.contains("Componente interativo"))
    }

    @Test
    fun `titulo do evento vence o CardHeader e OptionCard lista o titulo, nao o valor`() {
        val codigo = """
            cab = CardHeader("Do código")
            cards = OptionCards("rota", "radio", [OptionCard("n", "Nuvem", "2 dias"), OptionCard("g", "Git")])
        """.trimIndent()
        val t = projetar(usuario, componente(codigo, titulo = "Do evento")).last().texto
        assertTrue(t, t.contains("Mostrou: Do evento"))
        assertTrue(t, t.contains("Nuvem · Git"))
        assertFalse(t, t.contains("n ·"))
    }

    @Test
    fun `Simulator mostra o titulo dele e nao o html`() {
        val codigo = """root = Simulator("<div id=\"x\">calc</div><script>1+1</script>", "Calculadora de prazo", 300)"""
        val t = projetar(usuario, componente(codigo)).last().texto
        assertTrue(t, t.contains("Mostrou: Calculadora de prazo"))
        assertFalse(t, t.contains("<script>"))
        assertTrue(t, t.contains("Componente interativo"))
    }

    @Test
    fun `componente respondido mostra a resposta e sem aviso interativo`() {
        val codigo = """bts = Buttons([Button("Seguir com a nuvem", @ToAssistant("Seguir com a nuvem"), "primary"), Button("Agora não")])"""
        val t = projetar(usuario, componente(codigo, titulo = "Rota", extra = ""","resposta":"Seguir com a nuvem"""")).last().texto
        assertTrue(t, t.contains("Botões: Seguir com a nuvem · Agora não"))
        assertTrue(t, t.contains("→ Seguir com a nuvem"))
        assertFalse(t, t.contains("Componente interativo"))
    }

    @Test
    fun `componente sem titulo nem codigo reconhecivel nunca some`() {
        val t = projetar(usuario, """{"tipo":"componente","agente":"claude","cid":2,"spec":{"tipo":"openui","codigo":"root = Foo()"}}""").last().texto
        assertNotNull(t)
        assertTrue(t, t.contains("Mostrou: um componente"))
    }

    @Test
    fun `componente entra no mesmo turno do texto do agente`() {
        val msgs = projetar(
            usuario,
            """{"tipo":"texto","agente":"claude","texto":"Olha só:"}""",
            componente("""cab = CardHeader("Resumo")"""),
        )
        assertEquals(2, msgs.size)
        assertTrue(msgs.last().texto.startsWith("Olha só:"))
        assertTrue(msgs.last().texto.contains("Mostrou: Resumo"))
    }
}
