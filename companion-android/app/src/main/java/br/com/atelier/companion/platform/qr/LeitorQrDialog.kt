package br.com.atelier.companion.platform.qr

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.platform.network.TipoEndereco
import br.com.atelier.companion.theme.*

/**
 * Leitor do QR de pareamento. Usa a câmera (CameraX + ZXing, sem Play Services) e, sem câmera
 * ou sem permissão, aceita colar o JSON do QR. Em debug, "Explorar prévia" segue sem câmera.
 */
@Composable
fun LeitorQrDialog(
    fechar: () -> Unit,
    previa: () -> Unit,
    colarInicial: Boolean = false,
    aoConfirmar: (qrTexto: String) -> Unit,
) {
    val contexto = LocalContext.current
    val temCamera = remember {
        contexto.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
    }
    var camera by remember {
        mutableStateOf(
            ContextCompat.checkSelfPermission(contexto, Manifest.permission.CAMERA) ==
                PackageManager.PERMISSION_GRANTED
        )
    }
    var falhaCamera by remember { mutableStateOf(false) }
    var colar by rememberSaveable { mutableStateOf(colarInicial || !temCamera) }
    var texto by rememberSaveable { mutableStateOf("") }
    var erro by rememberSaveable { mutableStateOf<String?>(null) }
    var lido by remember { mutableStateOf<QrPareamentoV1?>(null) }
    var lidoBruto by remember { mutableStateOf("") }
    val pedirCamera =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
            camera = it
            if (!it) colar = true
        }

    fun processar(bruto: String) {
        if (lido != null) return
        when (val r = QrPareamentoV1.interpretar(bruto)) {
            is ResultadoQr.Valido -> {
                lido = r.qr
                lidoBruto = bruto
                erro = null
            }
            is ResultadoQr.Invalido -> erro = r.motivo
        }
    }

    AlertDialog(
        onDismissRequest = fechar,
        containerColor = cores.surfaceRaised,
        title = { Text("Ler QR Code", style = tipos.headlineSmall) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                val qr = lido
                if (qr != null) {
                    ResumoQr(qr)
                } else {
                    Text(
                        "No Atelier do PC, abra Rede → adicionar dispositivo e aponte para o QR.",
                        style = tipos.bodyMedium,
                    )
                    if (!colar && temCamera && camera && !falhaCamera) {
                        CameraQr(
                            Modifier.fillMaxWidth().height(260.dp).clip(formas.medium),
                            ::processar,
                        ) {
                            falhaCamera = true
                            colar = true
                        }
                    } else if (!colar && temCamera && !camera) {
                        Button({ pedirCamera.launch(Manifest.permission.CAMERA) }) {
                            Icon(Icons.Outlined.PhotoCamera, null)
                            Spacer(Modifier.width(8.dp))
                            Text("Permitir câmera")
                        }
                    }
                    if (colar) {
                        OutlinedTextField(
                            texto,
                            { texto = it; erro = null },
                            Modifier.fillMaxWidth(),
                            minLines = 3,
                            maxLines = 6,
                            label = { Text("JSON do QR") },
                            isError = erro != null,
                        )
                        Button({ processar(texto) }, enabled = texto.isNotBlank()) {
                            Text("Validar")
                        }
                    } else if (temCamera) {
                        TextButton({ colar = true }) { Text("Colar o código do QR") }
                    }
                    erro?.let { Text(it, style = tipos.bodyMedium, color = cores.sobreErro) }
                    if (BuildConfig.DEBUG) {
                        TextButton(previa) {
                            Text("Explorar prévia sem câmera", color = cores.textSecondary)
                        }
                    }
                }
            }
        },
        confirmButton = {
            if (lido != null) {
                TextButton({ aoConfirmar(lidoBruto) }, Modifier.testTag("btn_parear_qr")) {
                    Text("Parear com este PC")
                }
            }
        },
        dismissButton = { TextButton(fechar) { Text("Cancelar") } },
    )
}

@Composable
private fun ResumoQr(qr: QrPareamentoV1) {
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        Icon(Icons.Outlined.CheckCircle, null, tint = cores.link)
        Text("QR válido", style = tipos.titleMedium)
    }
    Text("Impressão digital", style = tipos.labelMedium, color = cores.textSecondary)
    Text("${qr.fpSha256.take(16)}…${qr.fpSha256.takeLast(8)}", style = tipos.bodySmall)
    Text("Endereços", style = tipos.labelMedium, color = cores.textSecondary)
    qr.enderecosPreferidos.forEach {
        val rotulo =
            when (it.tipo) {
                TipoEndereco.LAN -> "LAN"
                TipoEndereco.TAILSCALE -> "Tailscale"
                TipoEndereco.OUTRO -> "Outro"
            }
        Text("$rotulo · ${it.texto}", style = tipos.bodySmall)
    }
    Text(
        "Ao parear, este celular se registra no PC e passa a falar com ele por conexão cifrada (mTLS).",
        style = tipos.bodyMedium,
        color = cores.textSecondary,
    )
}
