package br.com.atelier.companion

import android.speech.SpeechRecognizer
import br.com.atelier.companion.platform.voice.AcumuladorDitado
import br.com.atelier.companion.platform.voice.MotorDitadoContinuo
import br.com.atelier.companion.platform.voice.MotorDitadoContinuo.Decisao
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Testes do fallback [MotorDitadoContinuo] (lógica pura em JVM). */
class DitadoContinuoTest {
    private fun motor(sessaoSegmentada: Boolean = false) =
        MotorDitadoContinuo(sessaoSegmentada).also { it.iniciar(sessaoSegmentada) }

    @Test
    fun `constantes espelham o SpeechRecognizer`() {
        assertEquals(SpeechRecognizer.ERROR_SPEECH_TIMEOUT, MotorDitadoContinuo.ERROR_SPEECH_TIMEOUT)
        assertEquals(SpeechRecognizer.ERROR_NO_MATCH, MotorDitadoContinuo.ERROR_NO_MATCH)
        assertEquals(SpeechRecognizer.ERROR_RECOGNIZER_BUSY, MotorDitadoContinuo.ERROR_RECOGNIZER_BUSY)
    }

    @Test
    fun `em API menor que 33 onResults com texto novo acumula e reinicia`() {
        val m = motor(sessaoSegmentada = false)
        val a = m.aoResultados("preciso revisar o relatório")
        assertEquals(Decisao.Reiniciar(80L, "preciso revisar o relatório"), a)
        val b = m.aoResultados("  e depois mandar para o time ")
        assertEquals(
            Decisao.Reiniciar(80L, "preciso revisar o relatório e depois mandar para o time"),
            b,
        )
        val c = m.aoResultados("amanhã cedo")
        assertEquals(
            Decisao.Reiniciar(
                80L,
                "preciso revisar o relatório e depois mandar para o time amanhã cedo",
            ),
            c,
        )
        assertTrue(m.ouvindoContinuo)
    }

    @Test
    fun `em API menor que 33 onResults vazio encerra silenciosamente preservando o texto`() {
        val m = motor(sessaoSegmentada = false)
        m.aoResultados("texto ditado")
        m.aoReiniciou()
        val fim = m.aoResultados("   ")
        assertEquals(Decisao.Terminar("texto ditado", falha = false), fim)
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `em Android 13 com sessao segmentada onSegmentResults acumula sem reiniciar`() {
        val m = motor(sessaoSegmentada = true)
        assertEquals(Decisao.Atualizar("primeira frase"), m.aoSegmento("primeira frase"))
        assertEquals(
            Decisao.Atualizar("primeira frase segunda frase"),
            m.aoSegmento("segunda frase"),
        )
        assertTrue(m.ouvindoContinuo)
        assertEquals(
            Decisao.Terminar("primeira frase segunda frase", falha = false),
            m.aoFimSessaoSegmentada(),
        )
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `em sessao segmentada onResults nao reinicia em loop`() {
        val m = motor(sessaoSegmentada = true)
        m.aoSegmento("parte um")
        val fim = m.aoResultados("parte dois")
        assertEquals(Decisao.Terminar("parte um parte dois", falha = false), fim)
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `parcial ao vivo se soma ao acumulado e nao duplica quando o resultado chega`() {
        val m = motor(sessaoSegmentada = false)
        m.aoResultados("primeira frase")
        assertEquals(Decisao.Atualizar("primeira frase segunda"), m.aoParcial("segunda"))
        assertEquals(Decisao.Atualizar("primeira frase segunda frase"), m.aoParcial("segunda frase"))
        val r = m.aoResultados("segunda frase") as Decisao.Reiniciar
        assertEquals("primeira frase segunda frase", r.texto)
    }

    @Test
    fun `timeout no silencio encerra silenciosamente preservando todo o texto sem reiniciar`() {
        val m = motor(sessaoSegmentada = false)
        m.aoResultados("compra leite")
        m.aoReiniciou()
        m.aoParcial("e pão")
        val fim = m.aoErro(SpeechRecognizer.ERROR_SPEECH_TIMEOUT)
        assertEquals(Decisao.Terminar("compra leite e pão", falha = false), fim)
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `no match no silencio encerra silenciosamente sem loop de 6 reinicios`() {
        val m = motor(sessaoSegmentada = false)
        m.aoResultados("já falei isso")
        m.aoReiniciou()
        val fim = m.aoErro(SpeechRecognizer.ERROR_NO_MATCH)
        assertEquals(Decisao.Terminar("já falei isso", falha = false), fim)
        assertFalse(m.ouvindoContinuo)
        // Callbacks posteriores são ignorados (0 apitos/reinícios extras).
        assertEquals(Decisao.Ignorar, m.aoErro(SpeechRecognizer.ERROR_NO_MATCH))
    }

    @Test
    fun `silencio imediato sem nenhuma fala encerra limpo sem falha nem reinicio`() {
        val m = motor(sessaoSegmentada = true)
        assertEquals(
            Decisao.Terminar("", falha = false),
            m.aoErro(SpeechRecognizer.ERROR_SPEECH_TIMEOUT),
        )
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `recognizer busy recria no maximo uma vez e nao entra em loop`() {
        val m = motor(sessaoSegmentada = false)
        m.aoParcial("teste")
        val primeiro = m.aoErro(SpeechRecognizer.ERROR_RECOGNIZER_BUSY) as Decisao.Reiniciar
        assertTrue(primeiro.recriar)
        assertEquals("teste", primeiro.texto)
        m.aoReiniciou()
        val segundo = m.aoErro(SpeechRecognizer.ERROR_RECOGNIZER_BUSY)
        assertEquals(Decisao.Terminar("teste", falha = false), segundo)
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `erro fatal para limpo entregando o que ja foi ouvido`() {
        for (erro in listOf(
            SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS,
            SpeechRecognizer.ERROR_NETWORK,
            SpeechRecognizer.ERROR_AUDIO,
            SpeechRecognizer.ERROR_SERVER,
        )) {
            val m = motor()
            m.aoResultados("texto salvo")
            m.aoParcial("parcial")
            assertEquals(Decisao.Terminar("texto salvo parcial", true), m.aoErro(erro))
            assertFalse(m.ouvindoContinuo)
            // callbacks atrasados do reconhecedor morto são ignorados
            assertEquals(Decisao.Ignorar, m.aoResultados("fantasma"))
            assertEquals(Decisao.Ignorar, m.aoErro(SpeechRecognizer.ERROR_NO_MATCH))
        }
    }

    @Test
    fun `encerrar entrega o acumulado completo com o resultado final do SO`() {
        val m = motor()
        m.aoResultados("um")
        m.aoReiniciou()
        m.aoParcial("dois")
        assertEquals(Decisao.AguardarEntrega(700L), m.pedirEncerrar())
        assertTrue(m.ouvindoContinuo)
        assertEquals(Decisao.Terminar("um dois", false), m.aoResultados("dois"))
        assertFalse(m.ouvindoContinuo)
    }

    @Test
    fun `encerrar sem onResults entrega acumulado mais parcial no prazo`() {
        val m = motor()
        m.aoResultados("um")
        m.aoReiniciou()
        m.aoParcial("dois três")
        m.pedirEncerrar()
        assertEquals(Decisao.Terminar("um dois três", false), m.aoPrazoDeEncerrar())
        // o prazo atrasado não entrega duas vezes
        assertEquals(Decisao.Ignorar, m.aoPrazoDeEncerrar())
    }

    @Test
    fun `encerrar com no match depois do stop entrega o parcial`() {
        val m = motor()
        m.aoParcial("quase")
        m.pedirEncerrar()
        assertEquals(Decisao.Terminar("quase", false), m.aoErro(SpeechRecognizer.ERROR_NO_MATCH))
    }

    @Test
    fun `encerrar entre dois trechos termina na hora sem esperar o SO`() {
        val m = motor()
        m.aoResultados("pronto") // reinício agendado, reconhecedor parado
        assertEquals(Decisao.Terminar("pronto", false), m.pedirEncerrar())
    }

    @Test
    fun `cancelar descarta tudo e ignora callbacks tardios`() {
        val m = motor()
        m.aoResultados("não quero isso")
        m.aoParcial("nem isso")
        m.cancelar()
        assertFalse(m.ouvindoContinuo)
        assertEquals("", m.texto)
        assertEquals(Decisao.Ignorar, m.aoResultados("tarde"))
        assertEquals(Decisao.Ignorar, m.pedirEncerrar())
        // e uma nova sessão começa limpa
        m.iniciar()
        assertEquals("", m.texto)
    }

    @Test
    fun `acumulador nao duplica repeticao nem texto cumulativo`() {
        val a = AcumuladorDitado()
        a.fecharTrecho("olá mundo")
        a.fecharTrecho("Mundo") // o motor repetiu o fim
        assertEquals("olá mundo", a.acumulado)
        a.fecharTrecho("olá mundo como vai") // cumulativo
        assertEquals("olá mundo como vai", a.acumulado)
        a.fecharTrecho("   ")
        assertEquals("olá mundo como vai", a.combinado)
    }

    @Test
    fun `consumirEEncerrar devolve acumulado mais parcial de imediato`() {
        val m = motor()
        m.aoResultados("primeira frase")
        m.aoParcial("segunda em curso")
        assertEquals("primeira frase segunda em curso", m.consumirEEncerrar())
        assertFalse(m.ouvindoContinuo)
        assertEquals("", m.texto)
    }

    @Test
    fun `consumirEEncerrar nao dispara terminar nem reinicia depois`() {
        val m = motor()
        m.aoParcial("enviar agora")
        assertEquals("enviar agora", m.consumirEEncerrar())
        assertEquals(Decisao.Ignorar, m.aoResultados("enviar agora"))
        assertEquals(Decisao.Ignorar, m.aoParcial("enviar agora"))
        assertEquals(Decisao.Ignorar, m.aoErro(MotorDitadoContinuo.ERROR_NO_MATCH))
        assertEquals(Decisao.Ignorar, m.aoPrazoDeEncerrar())
        assertEquals(Decisao.Ignorar, m.pedirEncerrar())
    }

    @Test
    fun `consumirEEncerrar com reinicio pendente e sem nada ouvido`() {
        val m = motor()
        m.aoResultados("entre dois trechos") // reinício agendado
        assertEquals("entre dois trechos", m.consumirEEncerrar())
        assertEquals("", motor().consumirEEncerrar())
    }
}
