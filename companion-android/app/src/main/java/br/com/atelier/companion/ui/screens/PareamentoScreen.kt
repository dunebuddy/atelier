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
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.model.DesafioIngresso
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
    aoConectarPorNome: (String) -> Unit = {},
    aoCancelarIngresso: () -> Unit = {},
) {
    val ocupado =
        situacao is EstadoPareamento.Pareando ||
            situacao is EstadoPareamento.Reconectando ||
            situacao is EstadoPareamento.Procurando ||
            situacao is EstadoPareamento.AguardandoAprovacao
    var etapa by rememberSaveable { mutableStateOf("") }
    var host by rememberSaveable { mutableStateOf("") }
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
            EstadoPareamento.Pareando -> StatusPareamento("Pareando com a Rede Pessoal…")
            EstadoPareamento.Reconectando -> StatusPareamento("Conectando à Rede Pessoal…")
            EstadoPareamento.Procurando -> StatusPareamento("Procurando o PC…")
            is EstadoPareamento.AguardandoAprovacao ->
                AguardandoAceite(situacao.desafio, aoCancelarIngresso)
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
        if (situacao !is EstadoPareamento.AguardandoAprovacao) {
            val podeConectar = !ocupado && host.isNotBlank()
            OutlinedTextField(
                host,
                { host = it },
                Modifier.fillMaxWidth().testTag("campo_ingresso_direto"),
                enabled = !ocupado,
                singleLine = true,
                shape = formas.medium,
                leadingIcon = { Icon(Icons.Outlined.Computer, null) },
                placeholder = { Text("Nome do PC ou IP (ex.: weltall ou 192.168.1.10)") },
                keyboardOptions =
                    KeyboardOptions(
                        keyboardType = KeyboardType.Uri,
                        imeAction = ImeAction.Go,
                        autoCorrectEnabled = false,
                    ),
                keyboardActions =
                    KeyboardActions(onGo = { if (podeConectar) aoConectarPorNome(host.trim()) }),
            )
            Spacer(Modifier.height(12.dp))
            Button(
                { aoConectarPorNome(host.trim()) },
                Modifier.fillMaxWidth().heightIn(min = 56.dp).testTag("btn_ingresso_direto"),
                enabled = podeConectar,
                shape = formas.medium,
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            ) {
                Text("Conectar", textAlign = TextAlign.Center)
            }
            Spacer(Modifier.height(20.dp))
            Text("ou, se preferir", style = tipos.labelMedium, color = cores.textSecondary)
            Spacer(Modifier.height(12.dp))
        }
        OutlinedButton(
            { etapa = "qr" },
            Modifier.fillMaxWidth().heightIn(min = 56.dp),
            enabled = !ocupado,
            shape = formas.medium,
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
        ) {
            Icon(Icons.Outlined.QrCodeScanner, null)
            Spacer(Modifier.width(12.dp))
            Text("Ler QR Code", color = cores.textPrimary, textAlign = TextAlign.Center)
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

/** Cartão da etapa 2 do ingresso direto: o código para conferir enquanto o PC não aceita. */
@Composable
private fun AguardandoAceite(desafio: DesafioIngresso, cancelar: () -> Unit) {
    Column(
        Modifier.fillMaxWidth()
            .padding(bottom = 16.dp)
            .clip(formas.medium)
            .background(cores.surfaceRaised)
            .padding(20.dp)
            .testTag("cartao_aguardando_aceite"),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(desafio.nomeServidor, style = tipos.titleMedium, textAlign = TextAlign.Center)
        Text(
            desafio.sasAgrupado,
            Modifier.testTag("sas_ingresso_direto"),
            style =
                tipos.displaySmall.copy(
                    fontFamily = FontFamily.Monospace,
                    fontSize = 44.sp,
                    letterSpacing = 4.sp,
                ),
        )
        Text(
            "Confirme este código e clique em Aceitar no seu computador",
            style = tipos.bodyMedium,
            color = cores.textSecondary,
            textAlign = TextAlign.Center,
        )
        CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp)
        TextButton(cancelar, Modifier.testTag("btn_cancelar_ingresso")) { Text("Cancelar") }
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
