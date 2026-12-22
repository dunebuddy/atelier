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
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.voice.DitadoAndroid
import br.com.atelier.companion.platform.voice.EstadoDitado
import br.com.atelier.companion.theme.*
import kotlinx.coroutines.delay

@Composable
fun VoiceComposer(
    capacidades: CapacidadesConversa,
    respondendo: Boolean,
    livre: Boolean,
    parar: () -> Unit,
    enviar: (String) -> Unit,
) {
    var texto by rememberSaveable { mutableStateOf("") }
    var simular by rememberSaveable { mutableStateOf(false) }
    var aviso by remember { mutableStateOf<String?>(null) }
    val contexto = LocalContext.current
    // O ditado só preenche o campo: nunca envia, nem por silêncio. O texto segue editável.
    val ditado = remember {
        DitadoAndroid(contexto) { ouvido, falha ->
            if (ouvido.isNotEmpty()) texto = "$texto $ouvido".trim()
            if (falha) aviso = "Não consegui ouvir. Tente de novo ou digite."
        }
    }
    DisposableEffect(ditado) { onDispose { ditado.liberar() } }
    val estadoDitado by ditado.estado.collectAsState()
    val ouvindo = simular || estadoDitado is EstadoDitado.Ouvindo
    val parcial = (estadoDitado as? EstadoDitado.Ouvindo)?.parcial.orEmpty()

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
    LaunchedEffect(simular) {
        if (simular) {
            delay(3000)
            texto = "$texto Faça um resumo dos custos.".trim()
            simular = false
        }
    }
    if (!capacidades.enviar) {
        Text(
            "Envio de texto liberado nas configurações do PC",
            Modifier.fillMaxWidth().background(cores.surfaceInset).padding(margem),
            color = cores.textSecondary,
            style = tipos.bodyMedium,
        )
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
        Row(
            Modifier.fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp)
                .background(cores.surfaceRaised, formas.large)
                .border(1.dp, cores.outlineStrong, formas.large)
                .padding(5.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(
                {
                    if (simular) simular = false
                    else if (ouvindo) ditado.encerrar()
                    else if (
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
                Icon(
                    if (ouvindo) Icons.Outlined.Stop else Icons.Outlined.MicNone,
                    if (ouvindo) "Encerrar ditado" else "Ditar mensagem",
                    tint = if (ouvindo) cores.link else cores.textPrimary,
                )
            }
            if (ouvindo) {
                // Prévia ao vivo: trechos já fechados + parcial. Cresce com a fala e rola sozinha.
                val rolagem = rememberScrollState()
                val aoVivo = if (simular) "" else parcial
                LaunchedEffect(aoVivo) { rolagem.animateScrollTo(rolagem.maxValue) }
                Column(Modifier.weight(1f).padding(vertical = 6.dp)) {
                    Text(
                        if (simular) "Ouvindo… (simulação)" else "Ouvindo… toque em Parar quando terminar",
                        color = cores.link,
                        style = tipos.labelMedium,
                    )
                    if (aoVivo.isNotEmpty())
                        Text(
                            aoVivo,
                            Modifier.heightIn(max = 132.dp)
                                .verticalScroll(rolagem)
                                .padding(top = 4.dp)
                                .testTag("previa_ditado"),
                            color = cores.textPrimary,
                            style = tipos.bodyLarge,
                        )
                }
                TextButton(
                    {
                        if (simular) simular = false else ditado.encerrar()
                    },
                    Modifier.testTag("btn_parar_ditado"),
                ) {
                    Text("Parar", color = cores.link, style = tipos.labelLarge)
                }
                IconButton(
                    {
                        simular = false
                        ditado.cancelar()
                    },
                    Modifier.testTag("btn_cancelar_ditado"),
                ) {
                    Icon(Icons.Outlined.Close, "Cancelar ditado", tint = cores.textSecondary)
                }
            } else
                BasicTextField(
                    texto,
                    { texto = it },
                    Modifier.weight(1f).padding(vertical = 8.dp).testTag("campo_mensagem"),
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
            FilledIconButton(
                {
                    if (respondendo) parar()
                    else {
                        enviar(texto)
                        texto = ""
                    }
                },
                Modifier.testTag("btn_enviar_ou_parar"),
                enabled =
                    if (respondendo) capacidades.parar else livre && texto.isNotBlank() && !ouvindo,
            ) {
                Icon(
                    if (respondendo) Icons.Outlined.Stop else Icons.Outlined.ArrowUpward,
                    if (respondendo) "Parar resposta" else "Enviar mensagem",
                )
            }
        }
    }
}
