package br.com.atelier.companion

import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.FileInputStream
import org.junit.Rule
import org.junit.Test
import org.junit.rules.RuleChain
import org.junit.rules.TestWatcher
import org.junit.runner.Description
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class CompanionFluxosTest {
    private val composeRule = createAndroidComposeRule<MainActivity>()

    private val limparEstadoRule =
        object : TestWatcher() {
            override fun starting(description: Description) {
                val ctx = InstrumentationRegistry.getInstrumentation().targetContext
                ctx.getSharedPreferences("aparencia", 0).edit().clear().commit()
            }
        }

    @get:Rule val regras: RuleChain = RuleChain.outerRule(limparEstadoRule).around(composeRule)

    private fun entrarNaPrevia() {
        composeRule.onNodeWithTag("tela_pareamento").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_previa_interativa").performScrollTo().performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("tela_conversa_host").assertIsDisplayed()
    }

    private fun capturarSeAtivado(nomeArquivo: String) {
        val args = InstrumentationRegistry.getArguments()
        if (args.getString("capturar_prints") != "true") return
        composeRule.waitForIdle()
        Thread.sleep(450)
        val uiAutomation = InstrumentationRegistry.getInstrumentation().uiAutomation
        uiAutomation.executeShellCommand("mkdir -p /data/local/tmp/prints-companion").use { pfd ->
            FileInputStream(pfd.fileDescriptor).readBytes()
        }
        uiAutomation
            .executeShellCommand("screencap -p /data/local/tmp/prints-companion/$nomeArquivo")
            .use { pfd -> FileInputStream(pfd.fileDescriptor).readBytes() }
    }

    @Test
    fun fluxo1_pareamentoEntraNaPreviaERenderizaTresAbas() {
        composeRule.onNodeWithTag("tela_pareamento").assertIsDisplayed()
        composeRule.onNodeWithText("Seu workspace, de perto.").assertIsDisplayed()
        capturarSeAtivado("01-pareamento.png")

        composeRule.onNodeWithTag("btn_previa_interativa").performScrollTo().performClick()
        composeRule.waitForIdle()

        composeRule.onNodeWithTag("tela_conversa_host").assertIsDisplayed()
        composeRule.onNodeWithTag("aba_conversa").assertIsDisplayed()
        composeRule.onNodeWithTag("aba_arquivos").assertIsDisplayed()
        composeRule.onNodeWithTag("aba_tarefas").assertIsDisplayed()
        composeRule
            .onNodeWithTag("titulo_conversa_topo")
            .assertIsDisplayed()
            .assertTextEquals("Painel de custos")
        capturarSeAtivado("02-conversa.png")
    }

    @Test
    fun fluxo2_navegacaoEntreConversaArquivosETarefasPreservaConteudo() {
        entrarNaPrevia()

        composeRule
            .onNodeWithTag("titulo_conversa_topo")
            .assertIsDisplayed()
            .assertTextEquals("Painel de custos")

        composeRule.onNodeWithTag("aba_arquivos").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_arquivos").assertIsDisplayed()
        composeRule.onNodeWithText("ALTERADOS NESTA CONVERSA").assertIsDisplayed()
        capturarSeAtivado("03-arquivos.png")

        composeRule.onNodeWithTag("aba_tarefas").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_tarefas").assertIsDisplayed()
        composeRule.onNodeWithText("2 de 5 etapas concluídas").assertIsDisplayed()
        capturarSeAtivado("05-tarefas.png")

        composeRule.onNodeWithTag("aba_conversa").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_conversa").assertIsDisplayed()
        composeRule
            .onNodeWithTag("titulo_conversa_topo")
            .assertIsDisplayed()
            .assertTextEquals("Painel de custos")
    }

    @Test
    fun fluxo3_arquivosAbreDiffAlternaVisualizacaoENavegaPastaAutorizada() {
        entrarNaPrevia()

        composeRule.onNodeWithTag("aba_arquivos").performClick()
        composeRule.waitForIdle()

        // Abrir diff de custos.sql dentro da aba Arquivos
        composeRule
            .onNode(hasText("custos.sql") and hasAnyAncestor(hasTestTag("aba_conteudo_arquivos")))
            .performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("tela_visualizador_arquivo").assertIsDisplayed()
        composeRule.onNodeWithTag("unified_diff_viewer").assertIsDisplayed()
        capturarSeAtivado("04-diff.png")

        // Alternar [ Arquivo ] e voltar para [ Alterações ]
        composeRule.onNodeWithTag("aba_arquivo").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithText("WITH custos AS (", substring = true).assertIsDisplayed()

        composeRule.onNodeWithTag("aba_alterações").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("unified_diff_viewer").assertIsDisplayed()

        // Voltar à aba Arquivos
        composeRule.onNodeWithTag("btn_voltar_topo").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_arquivos").assertIsDisplayed()

        // Navegar na pasta Artefatos e voltar à raiz autorizada
        composeRule
            .onNodeWithTag("aba_conteudo_arquivos")
            .performScrollToNode(hasText("Artefatos"))
        composeRule.onNodeWithText("Artefatos").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("btn_pasta_raiz").assertIsDisplayed()
        composeRule.onNodeWithText("despesas.png").assertIsDisplayed()

        composeRule.onNodeWithTag("btn_pasta_raiz").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithText("ALTERADOS NESTA CONVERSA").assertIsDisplayed()
    }

    @Test
    fun fluxo4_conversaRespondeQuestionCardEPendenciaSomeDaFila() {
        entrarNaPrevia()

        // Rolar até o QuestionCard e escolher "Mês anterior"
        composeRule
            .onNodeWithTag("lista_conversa")
            .performScrollToNode(hasTestTag("cartao_pergunta"))
        composeRule
            .onNodeWithTag("lista_conversa")
            .performScrollToNode(hasText("Mês anterior"))
        composeRule
            .onNode(hasText("Mês anterior") and hasAnyAncestor(hasTestTag("cartao_pergunta")))
            .performClick()
        composeRule.waitForIdle()

        // Conferir na gaveta que "Escolher período" saiu da fila de pendências
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("gaveta_contexto").assertIsDisplayed()
        composeRule.onAllNodesWithText("Escolher período").assertCountEquals(0)
        composeRule.onNodeWithText("Validar consulta SQL").assertIsDisplayed()
    }

    @Test
    fun fluxo5_gavetaAbreCanalArquiteturaNoSwarmERespondeAjuda() {
        entrarNaPrevia()

        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("gaveta_contexto").assertIsDisplayed()
        composeRule.onNodeWithText("PRECISANDO DE VOCÊ AGORA").assertIsDisplayed()
        capturarSeAtivado("06-gaveta.png")

        // Abrir #arquitetura diretamente pela pendência de ajuda
        composeRule.onNodeWithText("Decidir nível de detalhe").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("tela_swarm").assertIsDisplayed()
        composeRule
            .onNode(hasText("#arquitetura") and hasAnyAncestor(hasTestTag("tela_swarm")))
            .assertIsDisplayed()
        composeRule.onNodeWithTag("cartao_ajuda_swarm").assertIsDisplayed()
        capturarSeAtivado("07-swarm.png")

        // Responder pedido de ajuda
        composeRule.onNodeWithText("Consolidado mensal").performClick()
        composeRule.waitForIdle()
        composeRule
            .onAllNodesWithText("A troca está parada até você responder")
            .assertCountEquals(0)
        composeRule.onNodeWithText("Guardem o consolidado mensal.").assertIsDisplayed()
    }

    @Test
    fun fluxo6_folhaConexaoAlternaTemaClaroEEscuroSemPerderEstado() {
        entrarNaPrevia()

        composeRule.onNodeWithTag("pill_conexao").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("folha_conexao").assertIsDisplayed()

        // Alternar para Tema Claro
        composeRule.onNodeWithTag("tema_claro").performScrollTo().performClick()
        composeRule.waitForIdle()

        // Fechar folha e verificar tela de conversa intacta no tema claro
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("tela_conversa_host").assertIsDisplayed()
        composeRule
            .onNodeWithTag("titulo_conversa_topo")
            .assertIsDisplayed()
            .assertTextEquals("Painel de custos")
        capturarSeAtivado("08-tema-claro.png")

        // Reabrir folha e voltar para Tema Escuro
        composeRule.onNodeWithTag("pill_conexao").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("folha_conexao").assertIsDisplayed()
        composeRule.onNodeWithTag("tema_escuro").performScrollTo().performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("tema_escuro").assertIsDisplayed()
    }
}
