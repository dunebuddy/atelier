package br.com.atelier.companion.ui.components

import android.content.ActivityNotFoundException
import android.content.Intent
import android.speech.RecognizerIntent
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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@Composable
fun VoiceComposer(
    capacidades: CapacidadesConversa,
    respondendo: Boolean,
    livre: Boolean,
    parar: () -> Unit,
    enviar: (String) -> Unit,
) {
    var texto by rememberSaveable { mutableStateOf("") }
    var ouvindo by rememberSaveable { mutableStateOf(false) }
    var simular by rememberSaveable { mutableStateOf(false) }
    val ditado =
        rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) {
            resultado ->
            if (ouvindo && resultado.resultCode == android.app.Activity.RESULT_OK) {
                resultado.data
                    ?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)
                    ?.firstOrNull()
                    ?.let { texto = "$texto $it".trim() }
            }
            ouvindo = false
        }
    LaunchedEffect(simular) {
        if (simular) {
            delay(3000)
            texto = "$texto Faça um resumo dos custos.".trim()
            ouvindo = false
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
    Row(
        Modifier.fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 10.dp)
            .background(cores.surfaceRaised, formas.large)
            .border(1.dp, cores.outlineStrong, formas.large)
            .padding(5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconButton({
            if (ouvindo) {
                simular = false
                ouvindo = false
            } else {
                ouvindo = true
                try {
                    ditado.launch(
                        Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
                            .putExtra(RecognizerIntent.EXTRA_LANGUAGE, "pt-BR")
                            .putExtra(
                                RecognizerIntent.EXTRA_LANGUAGE_MODEL,
                                RecognizerIntent.LANGUAGE_MODEL_FREE_FORM,
                            )
                            .putExtra(RecognizerIntent.EXTRA_PROMPT, "Ouvindo… Volte para cancelar")
                    )
                } catch (_: ActivityNotFoundException) {
                    simular = true
                }
            }
        }) {
            Icon(
                if (ouvindo) Icons.Outlined.Close else Icons.Outlined.MicNone,
                if (ouvindo) "Cancelar ditado" else "Ditar",
                tint = if (ouvindo) cores.link else cores.textPrimary,
            )
        }
        if (ouvindo)
            Text(
                if (simular) "Ouvindo… (simulação)" else "Ouvindo…",
                Modifier.weight(1f),
                color = cores.link,
            )
        else
            BasicTextField(
                texto,
                { texto = it },
                Modifier.weight(1f).padding(vertical = 8.dp),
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
            enabled =
                if (respondendo) capacidades.parar else livre && texto.isNotBlank() && !ouvindo,
        ) {
            Icon(
                if (respondendo) Icons.Outlined.Stop else Icons.Outlined.ArrowUpward,
                if (respondendo) "Parar resposta" else "Enviar",
            )
        }
    }
}
