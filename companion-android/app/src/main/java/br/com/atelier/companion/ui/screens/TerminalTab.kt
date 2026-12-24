package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Send
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.theme.*
import kotlinx.coroutines.launch

@Composable
fun TerminalTab(
    sessao: Sessao,
    terminalId: String,
) {
    val repo = sessao.repo
    val terminalAtivo by repo.terminalAtivo.collectAsState()
    val saida by repo.saidaTerminal.collectAsState()
    val encerrado by repo.terminalEncerrado.collectAsState()
    val somenteLeitura by repo.somenteLeitura.collectAsState()
    var comando by rememberSaveable(terminalId) { mutableStateOf("") }
    val scrollSaida = rememberScrollState()
    var seguirFim by remember(terminalAtivo) { mutableStateOf(true) }
    val escopo = rememberCoroutineScope()

    LaunchedEffect(terminalId) { repo.assinarTerminal(terminalId) }

    LaunchedEffect(scrollSaida) {
        snapshotFlow { Triple(scrollSaida.isScrollInProgress, scrollSaida.value, scrollSaida.maxValue) }
            .collect { (arrastando, valor, max) ->
                val noFim = max <= 0 || valor >= max - 24
                if (arrastando && !noFim) seguirFim = false
                else if (noFim) seguirFim = true
            }
    }

    // O limite também cresce quando o teclado reduz o espaço para a saída.
    LaunchedEffect(scrollSaida, terminalAtivo) {
        snapshotFlow { scrollSaida.maxValue }.collect { max ->
            if (seguirFim && max != Int.MAX_VALUE && !scrollSaida.isScrollInProgress) scrollSaida.scrollTo(max)
        }
    }

    fun enviarComando() {
        val texto = comando
        if (somenteLeitura || terminalAtivo != terminalId || encerrado) return
        comando = ""
        seguirFim = true
        sessao.executar { escreverTerminal("$texto\r".toByteArray(Charsets.UTF_8)) }
    }

    fun enviarBytes(bytes: ByteArray) {
        if (somenteLeitura || terminalAtivo != terminalId || encerrado) return
        seguirFim = true
        sessao.executar { escreverTerminal(bytes) }
    }

    Column(
        Modifier.fillMaxSize()
            .padding(horizontal = 12.dp, vertical = 8.dp)
            .testTag("aba_conteudo_terminal"),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        if (terminalAtivo != terminalId) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
        } else {
            Box(
                Modifier.weight(1f)
                    .fillMaxWidth()
                    .clip(formas.medium)
                    .background(cores.surfaceInset)
                    .border(1.dp, cores.outline, formas.medium),
            ) {
                SelectionContainer {
                    Column(
                        Modifier.fillMaxSize()
                            .verticalScroll(scrollSaida)
                            .padding(12.dp),
                    ) {
                        Text(
                            text = saida.ifEmpty { "Conectado ao terminal. Aguardando saída…" },
                            style =
                                tipos.bodySmall.copy(
                                    fontFamily = FontFamily.Monospace,
                                    fontSize = 12.sp,
                                    lineHeight = 16.sp,
                                ),
                            color = cores.textPrimary,
                            modifier = Modifier.fillMaxWidth().testTag("texto_saida_terminal"),
                        )
                    }
                }
                if (!seguirFim && scrollSaida.maxValue > 0) {
                    Surface(
                        onClick = {
                            seguirFim = true
                            escopo.launch { scrollSaida.animateScrollTo(scrollSaida.maxValue) }
                        },
                        modifier =
                            Modifier.align(Alignment.BottomEnd)
                                .padding(10.dp)
                                .size(36.dp)
                                .testTag("btn_terminal_ir_fim"),
                        shape = CircleShape,
                        color = cores.surfaceRaised,
                        border = BorderStroke(1.dp, cores.outlineStrong),
                        shadowElevation = 2.dp,
                    ) {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            Icon(
                                Icons.Outlined.ArrowDownward,
                                "Ir para o final",
                                Modifier.size(18.dp),
                                tint = cores.textPrimary,
                            )
                        }
                    }
                }
            }

            if (encerrado) {
                Row(
                    Modifier.fillMaxWidth()
                        .clip(formas.small)
                        .background(cores.surfaceRaised)
                        .border(1.dp, cores.outline, formas.small)
                        .padding(horizontal = 12.dp, vertical = 8.dp)
                        .testTag("faixa_terminal_encerrado"),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        Icons.Outlined.Info,
                        null,
                        Modifier.size(16.dp),
                        tint = cores.textSecondary,
                    )
                    Text(
                        "Sessão de terminal encerrada no PC",
                        style = tipos.labelMedium,
                        color = cores.textSecondary,
                    )
                }
            } else {
                if (somenteLeitura) {
                    Row(
                        Modifier.fillMaxWidth()
                            .clip(formas.small)
                            .background(cores.surfaceRaised)
                            .border(1.dp, cores.outline, formas.small)
                            .padding(horizontal = 12.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            Icons.Outlined.Visibility,
                            null,
                            Modifier.size(16.dp),
                            tint = cores.textSecondary,
                        )
                        Text(
                            "Modo somente leitura: acompanhando saída ao vivo",
                            style = tipos.labelMedium,
                            color = cores.textSecondary,
                        )
                    }
                } else {
                    // Teclas rápidas
                    Row(
                        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        TeclaRapida("Ctrl+C") { enviarBytes(byteArrayOf(3)) }
                        TeclaRapida("Tab") { enviarBytes("\t".toByteArray(Charsets.UTF_8)) }
                        TeclaRapida("↑") { enviarBytes("\u001b[A".toByteArray(Charsets.UTF_8)) }
                        TeclaRapida("↓") { enviarBytes("\u001b[B".toByteArray(Charsets.UTF_8)) }
                        TeclaRapida("Esc") { enviarBytes("\u001b".toByteArray(Charsets.UTF_8)) }
                        TeclaRapida("←") { enviarBytes("\u001b[D".toByteArray()) }
                        TeclaRapida("→") { enviarBytes("\u001b[C".toByteArray()) }
                        TeclaRapida("Clear") { enviarBytes("clear\r".toByteArray(Charsets.UTF_8)) }
                    }
                    // Campo de comando + botão Enviar
                    Row(
                        Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        OutlinedTextField(
                            value = comando,
                            onValueChange = { comando = it },
                            modifier = Modifier.weight(1f).testTag("campo_comando_terminal"),
                            singleLine = true,
                            shape = formas.medium,
                            textStyle = tipos.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                            placeholder = {
                                Text(
                                    "Comando bash…",
                                    style = tipos.bodyMedium.copy(fontFamily = FontFamily.Monospace),
                                )
                            },
                            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                            keyboardActions = KeyboardActions(onSend = { enviarComando() }),
                        )
                        FilledIconButton(
                            onClick = ::enviarComando,
                            modifier = Modifier.size(48.dp).testTag("btn_enviar_terminal"),
                        ) {
                            Icon(Icons.AutoMirrored.Outlined.Send, "Enviar comando")
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun TeclaRapida(rotulo: String, aoTocar: () -> Unit) {
    Surface(
        onClick = aoTocar,
        shape = formas.small,
        color = cores.surfaceRaised,
        border = BorderStroke(1.dp, cores.outline),
    ) {
        Text(
            rotulo,
            Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
            style = tipos.labelMedium.copy(fontFamily = FontFamily.Monospace),
            color = cores.textPrimary,
            maxLines = 1,
        )
    }
}
