package br.com.atelier.companion

import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.lifecycle.ViewModelProvider
import br.com.atelier.companion.data.PreviewCompanionRepository
import br.com.atelier.companion.model.TipoPendencia
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.FileInputStream
import org.junit.Assert.assertTrue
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
    fun fluxo1_pareamentoEntraNaPreviaComFaixaUnica() {
        composeRule.onNodeWithTag("tela_pareamento").assertIsDisplayed()
        composeRule.onNodeWithText("Seu workspace, de perto.").assertIsDisplayed()
        capturarSeAtivado("01-pareamento.png")

        composeRule.onNodeWithTag("btn_previa_interativa").performScrollTo().performClick()
        composeRule.waitForIdle()

        composeRule.onNodeWithTag("tela_conversa_host").assertIsDisplayed()
        composeRule.onNodeWithTag("faixa_abas").assertIsDisplayed()
        // A faixa fica no topo (abaixo da Top Bar), acima do conteúdo e do compositor.
        val faixa = composeRule.onNodeWithTag("faixa_abas").getUnclippedBoundsInRoot()
        val ferramentas = composeRule.onNodeWithTag("btn_ferramentas").getUnclippedBoundsInRoot()
        assertTrue("faixa de abas deve ficar acima do compositor", faixa.bottom < ferramentas.top)
        composeRule.onNodeWithTag("btn_abas_bancada").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_ferramentas").assertIsDisplayed()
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

        composeRule.onNodeWithTag("btn_ferramentas").performClick()
        composeRule.onNodeWithText("Alterados").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_arquivos").assertIsDisplayed()
        composeRule.onNodeWithText("ALTERADOS NESTA CONVERSA").assertIsDisplayed()
        capturarSeAtivado("03-arquivos.png")

        composeRule.onNodeWithText("Plano").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_tarefas").assertIsDisplayed()
        composeRule.onNodeWithText("2 de 5 etapas concluídas").assertIsDisplayed()
        capturarSeAtivado("05-tarefas.png")

        voltar()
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

        composeRule.onNodeWithTag("btn_ferramentas").performClick()
        composeRule.onNodeWithText("Alterados").performClick()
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

        // O visualizador fecha a folha. Voltar retorna à conversa.
        composeRule.onNodeWithTag("btn_voltar_topo").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("aba_conteudo_arquivos").assertDoesNotExist()
        composeRule.onNodeWithTag("btn_ferramentas").performClick()
        composeRule.onNodeWithText("Pasta").performClick()
        // Navegar na pasta Artefatos e voltar à raiz autorizada
        composeRule
            .onNodeWithTag("aba_conteudo_arquivos")
            .performScrollToNode(hasText("Artefatos"))
        composeRule.onNodeWithText("Artefatos").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("btn_pasta_raiz").assertIsDisplayed()
        composeRule.onNodeWithText("despesas.png").assertIsDisplayed()

        composeRule.onNodeWithTag("btn_pasta_raiz").performClick()
        composeRule.onNodeWithText("Artefatos").assertIsDisplayed()
    }

    @Test
    fun fluxo4_conversaRespondeQuestionCardEPendenciaSomeDaFila() {
        entrarNaPrevia()

        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Geral").performClick()
        composeRule.onNodeWithTag("aba_bancada_0").performClick()
        composeRule.onNodeWithTag("aba_conteudo_documento").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_ferramentas").assertDoesNotExist()
        composeRule.onNodeWithTag("btn_atencao").performClick()
        composeRule.onNodeWithTag("folha_atencao").performScrollToNode(hasText("Mês anterior"))
        composeRule.onNodeWithText("Mês anterior").performClick()
        composeRule.onAllNodesWithText("Escolher período").assertCountEquals(0)
        composeRule.onNodeWithText("Validar consulta SQL").assertIsDisplayed()
        voltar()
        composeRule.onNodeWithTag("aba_conteudo_documento").assertIsDisplayed()
    }

    @Test
    fun fluxo5_gavetaAbreCanalArquiteturaNoSwarmERespondeAjuda() {
        entrarNaPrevia()

        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("gaveta_contexto").assertIsDisplayed()
        composeRule.onNodeWithText("BANCADAS ABERTAS").assertIsDisplayed()
        capturarSeAtivado("06-gaveta.png")

        composeRule.onNodeWithText("Swarm").performClick()
        composeRule.onNodeWithText("#arquitetura").performClick()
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

        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithTag("btn_preferencias").performClick()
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
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithTag("btn_preferencias").performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("folha_conexao").assertIsDisplayed()
        composeRule.onNodeWithTag("tema_escuro").performScrollTo().performClick()
        composeRule.waitForIdle()
        composeRule.onNodeWithTag("tema_escuro").assertIsDisplayed()
    }

    private fun voltar() {
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
        composeRule.waitForIdle()
    }

    @Test
    fun leitorNaoCriaAbaAteOPedidoExplicito() {
        entrarNaPrevia()
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Documentos").performClick()
        composeRule.onNodeWithText("Ata da reunião").performClick()
        composeRule.onNodeWithTag("faixa_abas").assertDoesNotExist()
        composeRule.onNodeWithText("Abrir como aba").performClick()
        composeRule.onNodeWithTag("aba_conteudo_documento").assertIsDisplayed()
        composeRule.onNodeWithText("A equipe decidiu manter o histórico mensal.").assertIsDisplayed()
        composeRule.onNodeWithText("▣ 6").assertIsDisplayed()
    }

    private fun alterarPrevia(alterar: PreviewCompanionRepository.() -> Unit) {
        composeRule.runOnIdle {
            val sessao = ViewModelProvider(composeRule.activity)[Sessao::class.java]
            (sessao.repo as PreviewCompanionRepository).alterar()
        }
    }

    @Test
    fun ultimaPendenciaFechaFolhaSemTrocarDeAba() {
        entrarNaPrevia()
        alterarPrevia { pendencias.value = pendencias.value.filter { it.tipo == TipoPendencia.PERGUNTA } }
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Geral").performClick()
        composeRule.onNodeWithTag("aba_bancada_0").performClick()
        composeRule.onNodeWithTag("aba_conteudo_documento").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_atencao").performClick()
        composeRule.onNodeWithText("Ir para a conversa").assertIsDisplayed()
        composeRule.onNodeWithText("Mês anterior").performClick()
        composeRule.onNodeWithTag("folha_atencao").assertDoesNotExist()
        composeRule.onNodeWithTag("aba_conteudo_documento").assertIsDisplayed()
    }

    @Test
    fun somenteLeituraBloqueiaEnvioEAjudaNoSwarm() {
        entrarNaPrevia()
        alterarPrevia { somenteLeitura.value = true }
        composeRule.onNodeWithTag("campo_mensagem").assertDoesNotExist()
        composeRule.onNodeWithTag("btn_ferramentas").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Swarm").performClick()
        composeRule.onNodeWithText("#arquitetura").performClick()
        composeRule.onNodeWithTag("campo_mensagem").assertDoesNotExist()
        composeRule.onNodeWithText("Consolidado mensal").assertIsNotEnabled()
        composeRule.onNodeWithText("Lançamentos diários").assertIsNotEnabled()
    }

    @Test
    fun terminalDaFotoSemIdOfereceNovaSessao() {
        entrarNaPrevia()
        alterarPrevia {
            mesas.value = mesas.value.map { mesa ->
                mesa.copy(abas = mesa.abas.map {
                    if (it.tipo == "terminal") it.copy(refId = it.terminalId, terminalId = null) else it
                })
            }
        }
        composeRule.onNodeWithTag("btn_abas_bancada").performClick()
        composeRule.onNodeWithText("bash · custos").performClick()
        composeRule.onNodeWithText("Sessão de terminal encerrada no PC").assertIsDisplayed()
        composeRule.onNodeWithTag("aba_conteudo_terminal").assertDoesNotExist()
        composeRule.onNodeWithText("Novo terminal bash").performClick()
        composeRule.onNodeWithTag("aba_conteudo_terminal").assertIsDisplayed()
    }

    @Test
    fun terminalNasceComoAba() {
        entrarNaPrevia()
        composeRule.onNodeWithTag("btn_abrir_aba").performClick()
        composeRule.onNodeWithText("Novo terminal bash").performClick()
        composeRule.onNodeWithTag("aba_conteudo_terminal").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_ferramentas").assertDoesNotExist()
        composeRule.onNodeWithText("Ctrl+C").assertIsDisplayed()
    }

    @Test
    fun historicoVoltaAoCatalogoEAoVivoSelecionaAbaNaGeral() {
        entrarNaPrevia()
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Conversas").performClick()
        composeRule.onNodeWithText("Caderno de decisões").performClick()
        composeRule.onNodeWithTag("faixa_abas").assertDoesNotExist()
        composeRule.onNodeWithTag("campo_mensagem").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_voltar_topo").performClick()
        composeRule.onNodeWithText("Rotina de ingestão").performClick()
        composeRule.onNodeWithTag("titulo_conversa_topo").assertTextEquals("Geral")
        composeRule.onNodeWithTag("aba_conteudo_conversa").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_ferramentas").assertDoesNotExist()
        composeRule.onNodeWithTag("btn_abas_bancada").assertDoesNotExist()
    }

    @Test
    fun seletorIncluiVisaoEGuardadasMostramFotoOuVazio() {
        entrarNaPrevia()
        composeRule.onNodeWithTag("btn_abas_bancada").performClick()
        composeRule.onNodeWithTag("folha_abas_bancada").performScrollToNode(hasText("Despesas"))
        composeRule.onNodeWithText("Despesas").performClick()
        composeRule.onNodeWithText("Ver tela do Arch").assertIsDisplayed()
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Planejamento").assertDoesNotExist()
        composeRule.onNodeWithText("Guardadas (2)").performClick()
        composeRule.onNodeWithText("Planejamento").performClick()
        composeRule.onNodeWithText("Última foto de", substring = true).assertIsDisplayed()
        composeRule.onNodeWithTag("btn_abrir_gaveta").performClick()
        composeRule.onNodeWithText("Pesquisa").performClick()
        composeRule.onNodeWithText("+ Abrir nesta bancada").assertIsDisplayed()
        composeRule.onNodeWithTag("aba_bancada_0").assertDoesNotExist()
    }
}
