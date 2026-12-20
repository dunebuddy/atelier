package br.com.atelier.companion.ui.screens

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.platform.qr.LeitorQrDialog
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun PareamentoScreen(entrar: () -> Unit) {
    var etapa by rememberSaveable { mutableStateOf("") }
    var codigo by rememberSaveable { mutableStateOf("") }
    Column(
        Modifier.fillMaxSize()
            .testTag("tela_pareamento")
            .background(cores.frame)
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 30.dp, vertical = 36.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Spacer(Modifier.weight(1f))
        AtelierMark(92.dp)
        Spacer(Modifier.height(20.dp))
        Text("Atelier", style = tipos.displaySmall.copy(fontSize = 44.sp, lineHeight = 54.sp))
        Text("C O M P A N I O N", style = tipos.labelMedium, color = cores.link)
        Spacer(Modifier.height(40.dp))
        Text("Sua bancada, de perto.", style = tipos.headlineSmall, textAlign = TextAlign.Center)
        Spacer(Modifier.height(12.dp))
        Text(
            "Acompanhe o trabalho dos agentes e responda quando precisarem de você.",
            style = tipos.bodyLarge,
            color = cores.textSecondary,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(48.dp))
        Spacer(Modifier.weight(1f))
        Button(
            { etapa = "qr" },
            Modifier.fillMaxWidth().heightIn(min = 56.dp),
            shape = formas.medium,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        ) {
            Icon(Icons.Outlined.QrCodeScanner, null)
            Spacer(Modifier.width(12.dp))
            Text("Ler QR Code", textAlign = TextAlign.Center)
        }
        Spacer(Modifier.height(12.dp))
        OutlinedButton(
            { etapa = "manual" },
            Modifier.fillMaxWidth().heightIn(min = 54.dp),
            shape = formas.medium,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        ) {
            Text("Usar código manual", color = cores.textPrimary, textAlign = TextAlign.Center)
        }
        if (BuildConfig.DEBUG) {
            Spacer(Modifier.height(16.dp))
            TextButton(entrar, Modifier.testTag("btn_previa_interativa")) {
                Text(
                    "Explorar prévia interativa",
                    color = cores.textSecondary,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
    when (etapa) {
        "" -> {}
        "qr" -> LeitorQrDialog({ etapa = "" }, entrar) { entrar() }
        else -> DialogoPareamento(etapa, codigo, { codigo = it }, { etapa = it }, entrar)
    }
}
