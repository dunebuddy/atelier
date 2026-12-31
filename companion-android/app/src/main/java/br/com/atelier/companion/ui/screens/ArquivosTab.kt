package br.com.atelier.companion.ui.screens

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun ArquivosTab(
    sessao: Sessao,
    conversa: ConversaResumo,
    visivel: Boolean,
    somenteAlterados: Boolean,
    abrir: (String) -> Unit,
    chat: () -> Unit,
) {
    if (!conversa.temPastaTrabalho && !somenteAlterados) {
        Text(
            "Esta conversa ainda não tem pasta de trabalho (arquivos).",
            Modifier.padding(margem),
            color = cores.textSecondary,
        )
        return
    }
    val repo = sessao.repo
    var pasta by rememberSaveable(somenteAlterados) { mutableStateOf("") }
    val alterados by repo.alterados.collectAsState()
    val carga by repo.transferencia.collectAsState()
    val raiz = pasta.isEmpty()
    val entradas by
        produceState(emptyList<EntradaPastaTrabalho>(), pasta, somenteAlterados) {
            if (conversa.temPastaTrabalho) value = repo.listarPasta(pasta)
        }
    BackHandler(visivel && !raiz) { pasta = pasta.substringBeforeLast('/', "") }
    key(pasta) {
        LazyColumn(
            Modifier.fillMaxSize().testTag("aba_conteudo_arquivos"),
            contentPadding = PaddingValues(horizontal = margem, vertical = 8.dp),
        ) {
            if (somenteAlterados) {
                item { Secao("Alterados nesta conversa") }
                items(alterados) { a ->
                    Linha(
                        Icons.Outlined.Code,
                        a.caminho.substringAfterLast('/'),
                        "${a.caminho.substringBeforeLast('/')}  ·  ${a.horario}",
                        true,
                        { ContagemDiff(a) },
                    ) {
                        abrir(a.caminho)
                    }
                }
                if (alterados.isEmpty()) item { Text("Nenhum arquivo alterado.") }
                return@LazyColumn
            } else if (!raiz)
                item {
                    Row(
                        Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        IconButton(
                            { pasta = pasta.substringBeforeLast('/', "") },
                            Modifier.testTag("btn_pasta_anterior"),
                        ) {
                            Icon(Icons.AutoMirrored.Outlined.ArrowBack, "Pasta anterior")
                        }
                        TextButton({ pasta = "" }, Modifier.testTag("btn_pasta_raiz")) {
                            Text("Raiz", maxLines = 1)
                        }
                        Text(
                            "/  $pasta",
                            Modifier.weight(1f),
                            style = tipos.labelMedium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }
            if (entradas.any { it.pasta }) item { Secao("Pastas") }
            items(entradas.filter { it.pasta }) { dir ->
                Linha(
                    Icons.Outlined.FolderOpen,
                    dir.caminho.substringAfterLast('/').replaceFirstChar { it.uppercase() },
                    fim = { Icon(Icons.Outlined.ChevronRight, null, tint = cores.textSecondary) },
                ) {
                    pasta = dir.caminho
                }
            }
            item { Secao(if (raiz) "Outros arquivos" else "Arquivos") }
            items(entradas.filterNot { it.pasta }) { arq ->
                val grande = arq.caminho.endsWith(".pdf", ignoreCase = true)
                val ehImagem =
                    arq.imagem != null ||
                        TipoArquivoMidia.ehImagemRaster(arq.mime, arq.caminho) ||
                        TipoArquivoMidia.ehSvg(arq.mime, arq.caminho)
                Linha(
                    when {
                        grande -> Icons.Outlined.PictureAsPdf
                        ehImagem -> Icons.Outlined.Image
                        else -> Icons.Outlined.Description
                    },
                    arq.caminho.substringAfterLast('/'),
                    fim = {
                        Text(arq.tamanho, style = tipos.labelMedium, color = cores.textSecondary)
                    },
                ) {
                    if (grande) sessao.executar { baixar(arq.caminho) } else abrir(arq.caminho)
                }
            }
            carga?.let { transferencia ->
                item {
                    TransferProgress(
                        transferencia,
                        { sessao.executar { cancelarTransferencia() } },
                        chat,
                    )
                }
            }
        }
    }
}
