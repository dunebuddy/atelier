package br.com.atelier.companion.ui.components

import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.CancellationSignal
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

@Composable
fun PermissionCard(
    cartao: CartaoPermissao,
    habilitada: Boolean,
    aprovar: () -> Unit,
    recusar: () -> Unit,
) {
    val contexto = LocalContext.current
    var confirmar by remember { mutableStateOf(false) }
    var sinalAtivo by remember(cartao) { mutableStateOf<CancellationSignal?>(null) }
    DisposableEffect(cartao) { onDispose { sinalAtivo?.cancel() } }
    val hora =
        Instant.ofEpochSecond(cartao.expiraEm)
            .atZone(ZoneId.systemDefault())
            .format(DateTimeFormatter.ofPattern("HH:mm:ss"))
    Column(
        Modifier.fillMaxWidth()
            .background(cores.surfaceRaised, formas.medium)
            .border(1.dp, cores.sobreAtencao.copy(alpha = .5f), formas.medium)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(Icons.Outlined.Shield, null, Modifier.size(20.dp), tint = cores.sobreAtencao)
            Text("Permissão de execução", style = tipos.titleMedium, color = cores.sobreAtencao)
        }
        Text("Validar a consulta no Arch", style = tipos.bodyLarge)
        Text(
            cartao.comando,
            Modifier.fillMaxWidth().background(cores.code, formas.small).padding(12.dp),
            style = tipos.bodySmall,
        )
        Text(
            "SHA-256\n${cartao.sha256Comando}",
            style = tipos.labelSmall,
            color = cores.textSecondary,
        )
        if (cartao.opcao != null) {
            Text(
                when (cartao.opcao) {
                    "allow_once" -> "Autorizada uma vez · prévia"
                    "expirada" -> "Permissão expirada"
                    else -> "Permissão recusada"
                },
                style = tipos.labelLarge,
            )
        } else if (habilitada) {
            Text(
                "Expira às $hora · uso único",
                style = tipos.labelMedium,
                color = cores.sobreAtencao,
            )
            Button(
                {
                    val tipo = BiometricManager.Authenticators.BIOMETRIC_STRONG
                    val biometria = contexto.getSystemService(BiometricManager::class.java)
                    if (biometria?.canAuthenticate(tipo) == BiometricManager.BIOMETRIC_SUCCESS) {
                        sinalAtivo?.cancel()
                        val novoSinal = CancellationSignal()
                        sinalAtivo = novoSinal
                        BiometricPrompt.Builder(contexto)
                            .setTitle("Autorizar uma vez")
                            .setDescription(cartao.comando)
                            .setAllowedAuthenticators(tipo)
                            .setNegativeButton("Cancelar", contexto.mainExecutor) { _, _ -> }
                            .build()
                            .authenticate(
                                novoSinal,
                                contexto.mainExecutor,
                                object : BiometricPrompt.AuthenticationCallback() {
                                    override fun onAuthenticationSucceeded(
                                        result: BiometricPrompt.AuthenticationResult
                                    ) {
                                        if (!novoSinal.isCanceled) aprovar()
                                    }
                                },
                            )
                    } else if (BuildConfig.DEBUG) confirmar = true
                },
                Modifier.fillMaxWidth().heightIn(min = 48.dp),
                shape = formas.medium,
            ) {
                Text("Autorizar com biometria")
            }
            TextButton(recusar, Modifier.fillMaxWidth()) {
                Text("Recusar", color = cores.sobreErro)
            }
        }
    }
    if (confirmar && cartao.opcao == null && BuildConfig.DEBUG) {
        AlertDialog(
            onDismissRequest = { confirmar = false },
            title = { Text("Simular autorização?", style = tipos.headlineSmall) },
            text = {
                Text(
                    "Biometria indisponível. Esta confirmação só altera a prévia. Nenhum comando será executado."
                )
            },
            confirmButton = {
                TextButton({
                    confirmar = false
                    aprovar()
                }) {
                    Text("Simular uma vez")
                }
            },
            dismissButton = { TextButton({ confirmar = false }) { Text("Cancelar") } },
        )
    }
}
