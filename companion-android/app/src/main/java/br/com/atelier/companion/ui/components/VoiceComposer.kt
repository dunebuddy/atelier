package br.com.atelier.companion.ui.components

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material.icons.rounded.StopCircle
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.platform.LocalContext
import androidx.core.content.ContextCompat
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.data.CompanionRepository
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.voice.DitadoHibrido
import br.com.atelier.companion.platform.voice.EstadoDitado
import br.com.atelier.companion.platform.voice.OrigemDitado
import br.com.atelier.companion.theme.*
import kotlinx.coroutines.delay

@Composable
fun VoiceComposer(
    capacidades: CapacidadesConversa,
    rascunhoExterno: String? = null,
    aoConsumirRascunho: () -> Unit = {},
    ferramentas: @Composable () -> Unit = {},
    anexar: @Composable () -> Unit = {},
    temAnexos: Boolean = false,
    envioBloqueado: Boolean = false,
    repo: CompanionRepository? = null,
    // por último: SwarmScreen segue passando o envio como lambda final
    enviar: (String) -> Boolean,
) {
    var texto by rememberSaveable { mutableStateOf("") }
    var simular by rememberSaveable { mutableStateOf(false) }
    var aviso by remember { mutableStateOf<String?>(null) }
    val contexto = LocalContext.current
    // O ditado só preenche o campo: nunca envia, nem por silêncio. O texto segue editável.
    val ditado = remember(repo) {
        DitadoHibrido(contexto, repo) { ouvido, falha ->
            if (ouvido.isNotEmpty()) texto = "$texto $ouvido".trim()
            if (falha) aviso = "Não consegui ouvir. Tente de novo ou digite."
        }
    }
    DisposableEffect(ditado) { onDispose { ditado.liberar() } }
    val estadoDitado by ditado.estado.collectAsState()
    val estadoOuvindo = estadoDitado as? EstadoDitado.Ouvindo
    val ouvindo = simular || estadoOuvindo != null
    val parcial = estadoOuvindo?.parcial.orEmpty()
    val ouvindoNoPc = !simular && estadoOuvindo?.origem == OrigemDitado.PC

    fun ouvir() {
        aviso = null
        if (!ditado.iniciar()) {
            if (BuildConfig.DEBUG) simular = true
            else aviso = "Ditado indisponível neste aparelho. Digite a mensagem."
        }
    }

    val pedirMicrofone =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
            if (it) ouvir() else aviso = "Sem permissão do microfone. Digite a mensagem."
        }
    // "Editar" da fila devolve o texto ao campo (somando ao que já foi digitado)
    LaunchedEffect(rascunhoExterno) {
        if (rascunhoExterno != null) {
            texto = if (texto.isBlank()) rascunhoExterno else "$texto\n$rascunhoExterno"
            aoConsumirRascunho()
        }
    }
    LaunchedEffect(simular) {
        if (simular) {
            delay(3000)
            texto = "$texto Faça um resumo dos custos.".trim()
            simular = false
        }
    }
    if (!capacidades.enviar) {
        Row(
            Modifier.fillMaxWidth().background(cores.surfaceInset).padding(horizontal = margem, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            ferramentas()
            Text(
                "Envio de texto indisponível nesta conversa",
                Modifier.weight(1f),
                color = cores.textSecondary,
                style = tipos.bodyMedium,
            )
        }
        return
    }
    Column {
        aviso?.let {
            Text(
                it,
                Modifier.padding(horizontal = 16.dp),
                style = tipos.labelMedium,
                color = cores.textSecondary,
            )
        }
        val textoAoVivo =
            listOf(texto.trim(), if (simular) "" else parcial.trim())
                .filter { it.isNotEmpty() }
                .joinToString(" ")
        // Enviar em 1 toque: se estiver ditando, fecha a escuta sem passar por aoTerminar.
        fun enviarAgora() {
            if (envioBloqueado) return
            val finalTexto =
                if (!ouvindo) texto.trim()
                else if (simular) {
                    simular = false
                    textoAoVivo
                } else {
                    val ouvido = ditado.consumirEEncerrar()
                    listOf(texto.trim(), ouvido.trim()).filter { it.isNotEmpty() }.joinToString(" ")
                }
            if (finalTexto.isNotEmpty() || temAnexos) {
                texto = if (enviar(finalTexto)) "" else finalTexto
            }
        }
        // Sempre Enviar (como no desktop): com o agente respondendo a mensagem entra na fila.
        // Parar vive no card "pensando…" do fim do fio, nunca aqui.
        val podeEnviar = !envioBloqueado && (temAnexos || (if (ouvindo) textoAoVivo else texto).isNotBlank())
        val botaoEnviar: @Composable () -> Unit = {
            FilledIconButton(
                { enviarAgora() },
                Modifier.testTag("btn_enviar_ou_parar"),
                enabled = podeEnviar,
            ) {
                Icon(Icons.Outlined.ArrowUpward, "Enviar mensagem")
            }
        }
        val moldura =
            Modifier.fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp)
                .background(cores.surfaceRaised, formas.large)
                .border(
                    1.dp,
                    if (ouvindo) cores.primary.copy(alpha = 0.55f) else cores.outlineStrong,
                    formas.large,
                )
        if (ouvindo) {
            val rolagem = rememberScrollState()
            LaunchedEffect(textoAoVivo) { rolagem.animateScrollTo(rolagem.maxValue) }
            Column(moldura.padding(horizontal = 12.dp, vertical = 8.dp)) {
                // andar de cima: o texto ouvido, em largura total, rolando até o fim
                if (textoAoVivo.isNotEmpty())
                    Text(
                        textoAoVivo,
                        Modifier.fillMaxWidth()
                            .heightIn(min = 36.dp, max = 140.dp)
                            .verticalScroll(rolagem)
                            .testTag("previa_ditado"),
                        color = cores.textPrimary,
                        style = tipos.bodyLarge,
                    )
                else
                    Row(
                        Modifier.fillMaxWidth().heightIn(min = 36.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.size(8.dp).background(cores.primary, CircleShape))
                        Text(
                            if (ouvindoNoPc) "Ouvindo (PC)…" else "Ouvindo…",
                            Modifier.padding(start = 8.dp).testTag("rotulo_ouvindo"),
                            color = cores.textSecondary,
                            style = tipos.bodyMedium,
                        )
                    }
                // andar de baixo: comandos
                Row(
                    Modifier.fillMaxWidth().padding(top = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(
                        {
                            simular = false
                            ditado.cancelar()
                        },
                        Modifier.testTag("btn_cancelar_ditado"),
                    ) {
                        Icon(Icons.Outlined.Close, "Cancelar ditado", tint = cores.textSecondary)
                    }
                    Icon(
                        Icons.Outlined.Mic,
                        null,
                        Modifier.padding(start = 4.dp).size(16.dp),
                        tint = cores.primary,
                    )
                    if (ouvindoNoPc) {
                        Text(
                            "PC",
                            Modifier.padding(start = 4.dp).testTag("badge_ditado_pc"),
                            color = cores.textSecondary,
                            style = tipos.labelSmall,
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    TextButton(
                        { if (simular) simular = false else ditado.encerrar() },
                        Modifier.testTag("btn_parar_ditado"),
                    ) {
                        Icon(Icons.Rounded.StopCircle, null, Modifier.size(18.dp), tint = cores.link)
                        Text(
                            "Parar",
                            Modifier.padding(start = 4.dp),
                            color = cores.link,
                            style = tipos.labelLarge,
                        )
                    }
                    Spacer(Modifier.width(4.dp))
                    botaoEnviar()
                }
            }
        } else
            Row(moldura.padding(5.dp), verticalAlignment = Alignment.CenterVertically) {
                ferramentas()
                anexar()
                BasicTextField(
                    texto,
                    { texto = it },
                    Modifier.weight(1f).padding(start = 12.dp, top = 8.dp, bottom = 8.dp).testTag("campo_mensagem"),
                    maxLines = 5,
                    textStyle = tipos.bodyLarge.copy(color = cores.textPrimary),
                    cursorBrush = SolidColor(cores.primary),
                    decorationBox = { campo ->
                        Box {
                            if (texto.isEmpty())
                                Text("Mensagem", color = cores.textSecondary, style = tipos.bodyLarge)
                            campo()
                        }
                    },
                )
                IconButton(
                    {
                        if (
                            ContextCompat.checkSelfPermission(
                                contexto,
                                Manifest.permission.RECORD_AUDIO,
                            ) == PackageManager.PERMISSION_GRANTED
                        )
                            ouvir()
                        else pedirMicrofone.launch(Manifest.permission.RECORD_AUDIO)
                    },
                    Modifier.testTag("btn_ditar"),
                ) {
                    Icon(Icons.Outlined.MicNone, "Ditar mensagem", tint = cores.textPrimary)
                }
                botaoEnviar()
            }
    }
}
