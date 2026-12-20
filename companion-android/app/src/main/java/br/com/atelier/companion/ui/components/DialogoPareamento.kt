package br.com.atelier.companion.ui.components

import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.theme.*

@Composable
fun DialogoPareamento(
    etapa: String,
    codigo: String,
    digitar: (String) -> Unit,
    mudar: (String) -> Unit,
    entrar: () -> Unit,
) {
    val fechar = { mudar("") }
    AlertDialog(
        onDismissRequest = fechar,
        containerColor = cores.surfaceRaised,
        title = { Text("Pareamento de demonstração", style = tipos.headlineSmall) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(14.dp)) {
                Text("Simulação local. Nenhuma conexão será feita com o PC.")
                when (etapa) {
                    "qr" -> {
                        Icon(
                            Icons.Outlined.QrCodeScanner,
                            null,
                            Modifier.size(100.dp).align(Alignment.CenterHorizontally),
                            tint = cores.primary,
                        )
                        Text(
                            "No Atelier do PC, abra Rede e escolha adicionar dispositivo. A leitura da câmera será simulada."
                        )
                    }
                    "manual" -> {
                        Text("Use o código de exemplo ATEL-2026 para simular a troca PAKE.")
                        OutlinedTextField(
                            codigo,
                            { digitar(it.take(9).uppercase()) },
                            singleLine = true,
                            label = { Text("Código de exemplo") },
                        )
                    }
                    else -> {
                        Text("Confira se o código SAS é igual nas duas telas antes de confirmar.")
                        Text("392 817", style = tipos.displaySmall, color = cores.link)
                    }
                }
            }
        },
        confirmButton = {
            if (BuildConfig.DEBUG)
                TextButton(
                    onClick = { if (etapa == "manual") mudar("sas") else entrar() },
                    enabled = etapa != "manual" || codigo == "ATEL-2026",
                ) {
                    Text(
                        when (etapa) {
                            "manual" -> "Comparar SAS"
                            "qr" -> "Simular leitura"
                            else -> "Os códigos coincidem"
                        }
                    )
                }
        },
        dismissButton = { TextButton(fechar) { Text("Cancelar") } },
    )
}
