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
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.security.AssinaturaPermissaoV2
import br.com.atelier.companion.platform.security.ChaveBiometricaPermissao
import br.com.atelier.companion.theme.*
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

@Composable
fun PermissionCard(
    cartao: CartaoPermissao,
    habilitada: Boolean,
    aprovar: (ByteArray?) -> Unit,
    recusar: () -> Unit,
    previa: Boolean = false,
) {
    val contexto = LocalContext.current
    var confirmar by remember(cartao) { mutableStateOf(false) }
    var aviso by remember(cartao) { mutableStateOf<String?>(null) }
    val chave = remember { ChaveBiometricaPermissao() }
    var sinalAtivo by remember(cartao) { mutableStateOf<CancellationSignal?>(null) }
    DisposableEffect(cartao) { onDispose { sinalAtivo?.cancel() } }
    val hora =
        Instant.ofEpochSecond(cartao.expiraEm)
            .atZone(ZoneId.systemDefault())
            .format(DateTimeFormatter.ofPattern("HH:mm:ss"))
    Column(
        Modifier.fillMaxWidth()
            .testTag("cartao_permissao")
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
            Text(
                "Permissão de execução",
                Modifier.weight(1f),
                style = tipos.titleMedium,
                color = cores.sobreAtencao,
            )
        }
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
                    "allow_once" -> "Autorizada uma vez"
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
                        val cripto =
                            try {
                                chave.criarCryptoObject()
                            } catch (_: Exception) {
                                aviso =
                                    "A chave biométrica foi invalidada. Pareie este celular de novo para aprovar permissões."
                                return@Button
                            }
                        val mensagem =
                            AssinaturaPermissaoV2.bytesCanonicos(
                                cartao.requestUuid.ifEmpty { "previa-${cartao.evento}" },
                                cartao.conversa,
                                cartao.evento,
                                "allow_once",
                                cartao.sha256Comando,
                                cartao.expiraEm,
                            )
                        sinalAtivo?.cancel()
                        val novoSinal = CancellationSignal()
                        sinalAtivo = novoSinal
                        aviso = null
                        BiometricPrompt.Builder(contexto)
                            .setTitle("Autorizar uma vez")
                            .setDescription(cartao.comando)
                            .setAllowedAuthenticators(tipo)
                            .setNegativeButton("Cancelar", contexto.mainExecutor) { _, _ -> }
                            .build()
                            .authenticate(
                                cripto,
                                novoSinal,
                                contexto.mainExecutor,
                                object : BiometricPrompt.AuthenticationCallback() {
                                    override fun onAuthenticationSucceeded(
                                        result: BiometricPrompt.AuthenticationResult
                                    ) {
                                        if (novoSinal.isCanceled) return
                                        try {
                                            val assinatura =
                                                chave.assinar(result.cryptoObject, mensagem)
                                            if (chave.verificar(mensagem, assinatura)) {
                                                aprovar(assinatura)
                                            } else aviso = "Assinatura não confere. Nada foi aprovado."
                                        } catch (_: Exception) {
                                            aviso = "Não foi possível assinar a aprovação."
                                        }
                                    }
                                },
                            )
                    } else if (previa && BuildConfig.DEBUG) confirmar = true
                    else aviso = "Biometria forte indisponível neste aparelho."
                },
                Modifier.fillMaxWidth().heightIn(min = 48.dp),
                shape = formas.medium,
                contentPadding = PaddingValues(horizontal = 16.dp, vertical = 12.dp),
            ) {
                Text("Autorizar com biometria", textAlign = TextAlign.Center)
            }
            aviso?.let { Text(it, style = tipos.labelMedium, color = cores.sobreErro) }
            TextButton(recusar, Modifier.fillMaxWidth()) {
                Text("Recusar", color = cores.sobreErro)
            }
        }
    }
    if (confirmar && cartao.opcao == null && previa && BuildConfig.DEBUG) {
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
                    aprovar(null)
                }) {
                    Text("Simular uma vez")
                }
            },
            dismissButton = { TextButton({ confirmar = false }) { Text("Cancelar") } },
        )
    }
}
