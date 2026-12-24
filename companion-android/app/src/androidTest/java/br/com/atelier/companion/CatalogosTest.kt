package br.com.atelier.companion

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.data.PreviewCompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.AtelierTheme
import br.com.atelier.companion.ui.screens.ConversasScreen
import br.com.atelier.companion.ui.screens.DocumentosScreen
import br.com.atelier.companion.ui.screens.PaginacaoCatalogo
import kotlinx.coroutines.flow.MutableStateFlow
import org.junit.Rule
import org.junit.Test

class CatalogosTest {
    @get:Rule val tela = createComposeRule()

    @Test
    fun documentosPreservamVisoesEItensSemCodigoAposFalhaENovaTentativa() {
        val paginas = PaginacaoCatalogo<CatalogoDocumentos>()
        val repo = object : CompanionRepository by PreviewCompanionRepository() {
            var falhar = true
            override suspend fun listarDocumentos(
                busca: String?, visaoId: String?, somenteFavoritos: Boolean, deslocamento: Int,
            ): CatalogoDocumentos? {
                if (deslocamento == 0) return CatalogoDocumentos(
                    listOf(VisaoDocumentos("1", "Notas", contagem = 2)),
                    listOf(DocumentoResumo("", "Primeira nota", "Nota")), 1,
                )
                if (falhar) {
                    falhar = false
                    return null
                }
                return CatalogoDocumentos(emptyList(), listOf(DocumentoResumo("", "Segunda nota", "Nota")))
            }
        }
        tela.setContent { AtelierTheme(Tema.CLARO) { DocumentosScreen(repo, 0, paginas) {} } }
        tela.onNodeWithText("Segunda nota").assertDoesNotExist()
        tela.onNodeWithText("Carregar mais").performClick()
        tela.onNodeWithText("Nenhum documento encontrado.").assertDoesNotExist()
        tela.onNodeWithText("Catálogo indisponível. Tentar novamente").performClick()
        tela.onNodeWithText("Notas · 2").assertIsDisplayed()
        tela.onNodeWithText("Primeira nota").assertIsDisplayed()
        tela.onNodeWithText("Segunda nota").assertIsDisplayed()
        tela.onNodeWithText("Carregar mais").assertDoesNotExist()
    }

    @Test
    fun conversasAnexamHistoricoSemRemoverAoVivo() {
        val paginas = PaginacaoCatalogo<PaginaConversas>()
        val repo = object : CompanionRepository by PreviewCompanionRepository() {
            override suspend fun listarHistorico(busca: String?, deslocamento: Int): PaginaConversas {
                val viva = ConversaResumo("1", "Atual", "pc", CapacidadesConversa())
                return if (deslocamento == 0) PaginaConversas(listOf(viva), 1)
                else PaginaConversas(listOf(viva.copy(id = "2", titulo = "Antiga", aberta = false)))
            }
        }
        tela.setContent { AtelierTheme(Tema.CLARO) { ConversasScreen(repo, 0, paginas) {} } }
        tela.onNodeWithText("Antiga").assertDoesNotExist()
        tela.onNodeWithText("Carregar mais").performClick()
        tela.onNodeWithText("Atual").assertIsDisplayed()
        tela.onNodeWithText("Antiga").assertIsDisplayed()
        tela.onNodeWithText("Carregar mais").assertDoesNotExist()
    }

    @Test
    fun pcAntigoPedeAtualizacaoSemConsultarDocumentos() {
        val paginas = PaginacaoCatalogo<CatalogoDocumentos>()
        val repo = object : CompanionRepository by PreviewCompanionRepository() {
            override val capacidades = MutableStateFlow(emptyList<String>())
            override suspend fun listarDocumentos(
                busca: String?, visaoId: String?, somenteFavoritos: Boolean, deslocamento: Int,
            ): CatalogoDocumentos = error("PC sem documento_listar")
        }
        tela.setContent { AtelierTheme(Tema.CLARO) { DocumentosScreen(repo, 0, paginas) {} } }
        tela.onNodeWithText("Atualize o Atelier no PC para listar documentos").assertIsDisplayed()
    }
}
