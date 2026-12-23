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
import br.com.atelier.companion.platform.network.EstadoPareamento
import br.com.atelier.companion.platform.qr.LeitorQrDialog
import br.com.atelier.companion.theme.*
import br.com.atelier.companion.ui.components.*

@Composable
fun PareamentoScreen(
    entrar: () -> Unit,
    situacao: EstadoPareamento = EstadoPareamento.Ocioso,
    pareadoReal: Boolean = false,
    aoParear: (String) -> Unit = {},
    aoReconectar: () -> Unit = {},
    aoDesparear: () -> Unit = {},
) {
    val ocupado = situacao is EstadoPareamento.Pareando || situacao is EstadoPareamento.Reconectando
    var etapa by rememberSaveable { mutableStateOf("") }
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
        Text("Seu workspace, de perto.", style = tipos.headlineSmall, textAlign = TextAlign.Center)
        Spacer(Modifier.height(12.dp))
        Text(
            "Acompanhe o trabalho dos agentes e responda quando precisarem de você.",
            style = tipos.bodyLarge,
            color = cores.textSecondary,
            textAlign = TextAlign.Center,
        )
        Spacer(Modifier.height(48.dp))
        Spacer(Modifier.weight(1f))
        when (situacao) {
            EstadoPareamento.Pareando -> StatusPareamento("Pareando com o PC…")
            EstadoPareamento.Reconectando -> StatusPareamento("Conectando ao PC…")
            is EstadoPareamento.Erro ->
                Text(
                    situacao.mensagem,
                    Modifier.testTag("erro_pareamento").padding(bottom = 16.dp),
                    style = tipos.bodyMedium,
                    color = cores.sobreErro,
                    textAlign = TextAlign.Center,
                )
            EstadoPareamento.Ocioso -> {}
        }
        if (pareadoReal) {
            Button(
                aoReconectar,
                Modifier.fillMaxWidth().heightIn(min = 56.dp).testTag("btn_reconectar_pc"),
                enabled = !ocupado,
                shape = formas.medium,
            ) {
                Text("Tentar conectar de novo")
            }
            TextButton(aoDesparear, Modifier.testTag("btn_desparear_pc"), enabled = !ocupado) {
                Text("Desparear este celular", color = cores.textSecondary)
            }
            Spacer(Modifier.height(12.dp))
        }
        Button(
            { etapa = "qr" },
            Modifier.fillMaxWidth().heightIn(min = 56.dp),
            enabled = !ocupado,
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
            enabled = !ocupado,
            shape = formas.medium,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        ) {
            Text("Usar código manual", color = cores.textPrimary, textAlign = TextAlign.Center)
        }
        if (BuildConfig.DEBUG && !pareadoReal) {
            Spacer(Modifier.height(16.dp))
            TextButton(entrar, Modifier.testTag("btn_previa_interativa")) {
                Text(
                    "Abrir prévia offline",
                    color = cores.textSecondary,
                    textAlign = TextAlign.Center,
                )
            }
        }
    }
    if (etapa.isNotEmpty()) {
        LeitorQrDialog(
            fechar = { etapa = "" },
            previa = entrar,
            colarInicial = etapa == "manual",
        ) { qrTexto ->
            etapa = ""
            aoParear(qrTexto)
        }
    }
}

@Composable
private fun StatusPareamento(texto: String) {
    Row(
        Modifier.padding(bottom = 16.dp).testTag("status_pareamento"),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
        Text(texto, style = tipos.bodyMedium, color = cores.textSecondary)
    }
}
