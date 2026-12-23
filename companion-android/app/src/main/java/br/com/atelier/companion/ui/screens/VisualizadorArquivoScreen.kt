package br.com.atelier.companion.ui.screens

import android.graphics.BitmapFactory
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.WrapText
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.testTag
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun VisualizadorArquivoScreen(repo: CompanionRepository, caminho: String, voltar: () -> Unit) {
    BackHandler { voltar() }
    val dados by
        produceState<Pair<EntradaPastaTrabalho?, DiffUnificado?>?>(null, caminho) {
            value = repo.abrirArquivo(caminho) to repo.abrirDiff(caminho)
        }
    var aba by rememberSaveable(caminho) { mutableIntStateOf(0) }
    var quebrar by rememberSaveable { mutableStateOf(true) }
    val arquivo = dados?.first
    val diff = dados?.second
    Surface(Modifier.fillMaxSize().testTag("tela_visualizador_arquivo")) {
        Column {
            AcoesTopo(caminho.substringAfterLast('/'), voltar) {
                val temQuebra =
                    diff != null ||
                        (arquivo != null &&
                            arquivo.imagem == null &&
                            !caminho.endsWith(".md") &&
                            !caminho.endsWith(".txt"))
                if (temQuebra) {
                    IconToggleButton(
                        quebrar,
                        { quebrar = it },
                        Modifier.testTag("btn_quebrar_linhas"),
                    ) {
                        Icon(
                            Icons.AutoMirrored.Outlined.WrapText,
                            if (quebrar) "Desativar quebra de linhas"
                            else "Ativar quebra de linhas",
                        )
                    }
                }
            }
            if (diff != null) ContextTabs(listOf("Alterações", "Arquivo"), aba) { aba = it }
            when {
                dados == null -> LinearProgressIndicator(Modifier.fillMaxWidth())
                arquivo == null -> Text("Arquivo indisponível", Modifier.padding(margem))
                diff != null && aba == 0 -> UnifiedDiffViewer(diff, quebrar)
                arquivo.imagem != null -> {
                    val bitmap =
                        remember(arquivo) {
                            val bytes = arquivo.imagem.toByteArray()
                            BitmapFactory.decodeByteArray(bytes, 0, bytes.size)?.asImageBitmap()
                        }
                    if (bitmap != null)
                        Image(bitmap, caminho, Modifier.fillMaxSize().padding(margem))
                }
                caminho.endsWith(".md") -> LeitorMarkdown(arquivo.conteudo)
                caminho.endsWith(".txt") ->
                    Text(
                        arquivo.conteudo,
                        Modifier.verticalScroll(rememberScrollState()).padding(margem),
                    )
                else -> CodigoNumerado(arquivo.conteudo, quebrar)
            }
        }
    }
}
