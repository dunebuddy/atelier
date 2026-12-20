package br.com.atelier.companion

import br.com.atelier.companion.model.Tema
import br.com.atelier.companion.theme.PaletasAtelier
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class TemasAtelierTest {
    private val slugsDesktop =
        listOf(
            "escuro", "claro", "nord", "catppuccin-latte", "catppuccin-frappe",
            "catppuccin-macchiato", "catppuccin-mocha", "tokyo-night", "dracula",
            "gruvbox-escuro", "one-dark", "solarized-claro", "rose-pine",
        )

    private fun rgb(c: Int) = c and 0xFFFFFF

    /** Lê `[cores]`/`[etiquetas]` do TOML do desktop (fonte da verdade), sem dependências. */
    private fun toml(slug: String): Map<String, String> {
        val dir =
            generateSequence(File("").absoluteFile) { it.parentFile }
                .map { File(it, "core/temas") }
                .first { it.isDirectory }
        return File(dir, "$slug.toml").readLines().mapNotNull {
            Regex("""^([a-z0-9-]+)\s*=\s*"([^"]*)"""").find(it.trim())?.destructured?.let { (k, v) -> k to v }
        }.toMap()
    }

    private fun hex(s: String) = s.removePrefix("#").toInt(16)

    @Test
    fun `os 13 slugs nativos sao identicos ao desktop e mais dois modos automaticos`() {
        assertEquals(slugsDesktop, Tema.nativos.map { it.slug })
        assertEquals(13, Tema.nativos.size)
        assertEquals("sistema", Tema.SISTEMA.slug)
        assertEquals("desktop", Tema.DESKTOP.slug)
        assertEquals(15, Tema.entries.size)
        assertEquals(10, Tema.escuros.size)
        assertEquals(3, Tema.claros.size)
        assertEquals(
            setOf(Tema.CLARO, Tema.CATPPUCCIN_LATTE, Tema.SOLARIZED_CLARO),
            Tema.claros.toSet(),
        )
        assertEquals("Catppuccin Mocha", Tema.CATPPUCCIN_MOCHA.titulo)
        assertEquals("Rosé Pine", Tema.ROSE_PINE.titulo)
        assertEquals("Tokyo Night", Tema.TOKYO_NIGHT.titulo)
        assertEquals("Gruvbox Escuro", Tema.GRUVBOX_ESCURO.titulo)
    }

    @Test
    fun `todo tema nativo tem paleta distinta com texto legivel e base coerente`() {
        for (t in Tema.nativos) {
            val p = PaletasAtelier.de(t)
            assertEquals(t.slug, t.baseEscura, p.escuro)
            assertNotEquals(t.slug, p.surface, p.textPrimary)
            assertNotEquals(t.slug, p.surface, p.primary)
            assertTrue("${t.slug} contraste texto", PaletasAtelier.contraste(p.textPrimary, p.surface) >= 4.5)
            assertTrue("${t.slug} contraste acento", PaletasAtelier.contraste(p.onPrimary, p.primary) >= 3.0)
            for ((fundo, texto) in listOf(
                p.sucesso to p.sobreSucesso, p.atencao to p.sobreAtencao,
                p.erro to p.sobreErro, p.info to p.sobreInfo,
            )) {
                assertTrue("${t.slug} pílula", PaletasAtelier.contraste(texto, fundo) >= 4.5)
                assertNotEquals(t.slug, fundo, p.surface)
            }
        }
        val paletas = Tema.nativos.map { PaletasAtelier.de(it).surface }
        assertEquals("fundos todos distintos", paletas.size, paletas.toSet().size)
    }

    @Test
    fun `tokens de cada TOML do desktop sao mapeados fielmente`() {
        for (t in Tema.nativos.filter { it != Tema.ESCURO && it != Tema.CLARO }) {
            val m = toml(t.slug)
            assertEquals(t.titulo, m.getValue("nome"))
            assertEquals(if (t.baseEscura) "escuro" else "claro", m.getValue("base"))
            val p = PaletasAtelier.de(t)
            assertEquals("${t.slug} moldura", hex(m.getValue("moldura")), rgb(p.frame))
            assertEquals("${t.slug} bg", hex(m.getValue("bg")), rgb(p.surface))
            assertEquals("${t.slug} bg-elev", hex(m.getValue("bg-elev")), rgb(p.surfaceRaised))
            assertEquals("${t.slug} bg-fundo", hex(m.getValue("bg-fundo")), rgb(p.surfaceInset))
            assertEquals("${t.slug} codigo", hex(m.getValue("codigo")), rgb(p.code))
            assertEquals("${t.slug} texto", hex(m.getValue("texto")), rgb(p.textPrimary))
            assertEquals("${t.slug} texto-2", hex(m.getValue("texto-2")), rgb(p.textSecondary))
            assertEquals("${t.slug} borda", hex(m.getValue("borda")), rgb(p.outline))
            assertEquals("${t.slug} borda-forte", hex(m.getValue("borda-forte")), rgb(p.outlineStrong))
            assertEquals("${t.slug} acento", hex(m.getValue("acento")), rgb(p.primary))
            assertEquals("${t.slug} link", hex(m.getValue("acento")), rgb(p.link))
            assertEquals("${t.slug} acento-texto", hex(m.getValue("acento-texto")), rgb(p.onPrimary))
        }
    }

    @Test
    fun `escuro e claro base continuam com os valores originais`() {
        assertEquals(0x252422, rgb(PaletasAtelier.de(Tema.ESCURO).surface))
        assertEquals(0xE0835F, rgb(PaletasAtelier.de(Tema.ESCURO).primary))
        assertEquals(0xFBFAF6, rgb(PaletasAtelier.de(Tema.CLARO).surface))
        assertEquals(0xB8572F, rgb(PaletasAtelier.de(Tema.CLARO).primary))
    }

    @Test
    fun `slug desconhecido ou vazio nao vira tema e nativoPorSlug rejeita automaticos`() {
        assertEquals(Tema.NORD, Tema.dePorSlug("nord"))
        assertEquals(Tema.SISTEMA, Tema.dePorSlug("sistema"))
        assertNull(Tema.dePorSlug("inexistente"))
        assertNull(Tema.dePorSlug(""))
        assertNull(Tema.dePorSlug(null))
        assertEquals(Tema.DRACULA, Tema.nativoPorSlug("dracula"))
        assertNull(Tema.nativoPorSlug("desktop"))
        assertNull(Tema.nativoPorSlug("sistema"))
    }

    @Test
    fun `desktop resolve para o tema do PC e cai no sistema se nulo ou invalido`() {
        assertEquals(Tema.NORD, Tema.DESKTOP.resolver(Tema.NORD, sistemaEscuro = false))
        assertEquals(Tema.CATPPUCCIN_LATTE, Tema.DESKTOP.resolver(Tema.CATPPUCCIN_LATTE, true))
        assertEquals(Tema.CLARO, Tema.DESKTOP.resolver(null, sistemaEscuro = false))
        assertEquals(Tema.ESCURO, Tema.DESKTOP.resolver(null, sistemaEscuro = true))
        // slug inválido do servidor vira nulo em nativoPorSlug
        val invalido = Tema.nativoPorSlug("tema-que-nao-existe")
        assertEquals(Tema.ESCURO, Tema.DESKTOP.resolver(invalido, sistemaEscuro = true))
        // um automático nunca é aceito como tema do PC
        assertEquals(Tema.CLARO, Tema.DESKTOP.resolver(Tema.SISTEMA, sistemaEscuro = false))
    }

    @Test
    fun `sistema segue o escuro do aparelho e escolha explicita e respeitada`() {
        assertEquals(Tema.ESCURO, Tema.SISTEMA.resolver(Tema.NORD, true))
        assertEquals(Tema.CLARO, Tema.SISTEMA.resolver(Tema.NORD, false))
        assertEquals(Tema.TOKYO_NIGHT, Tema.TOKYO_NIGHT.resolver(Tema.NORD, false))
    }
}
