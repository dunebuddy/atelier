package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.platform.arquivos.AcoesArquivoAndroid
import br.com.atelier.companion.theme.*

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TransferProgress(carga: TransferenciaP0, cancelar: () -> Unit, chat: () -> Unit) {
    val contexto = LocalContext.current
    var aviso by remember(carga.caminho, carga.arquivoLocal) { mutableStateOf<String?>(null) }
    val titulo = buildString {
        append(carga.caminho.substringAfterLast('/'))
        carga.tamanho?.takeIf { it.isNotBlank() }?.let { append(" · ").append(it) }
    }
    Column(
        Modifier.fillMaxWidth()
            .padding(vertical = 12.dp)
            .background(cores.surfaceInset, formas.medium)
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(titulo, style = tipos.titleMedium)
        when {
            carga.cancelada -> Text("Transferência cancelada", color = cores.textSecondary)
            carga.progresso >= 1f -> {
                Text("Download concluído", color = cores.sobreSucesso)
                val arquivoLocal = carga.arquivoLocal
                val mime = TipoArquivoMidia.mimeResolvido(carga.mime, carga.caminho)
                if (arquivoLocal != null && arquivoLocal.exists()) {
                    FlowRow(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        FilledTonalButton(
                            onClick = {
                                val res = AcoesArquivoAndroid.abrirArquivoLocal(contexto, arquivoLocal, mime)
                                aviso = res.exceptionOrNull()?.message
                            },
                        ) {
                            Icon(Icons.AutoMirrored.Outlined.OpenInNew, null, Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Abrir")
                        }
                        OutlinedButton(
                            onClick = {
                                val res =
                                    AcoesArquivoAndroid.compartilharArquivoLocal(
                                        contexto,
                                        arquivoLocal,
                                        mime,
                                        carga.caminho.substringAfterLast('/'),
                                    )
                                aviso = res.exceptionOrNull()?.message
                            },
                        ) {
                            Icon(Icons.Outlined.Share, null, Modifier.size(18.dp))
                            Spacer(Modifier.width(6.dp))
                            Text("Compartilhar")
                        }
                    }
                }
                aviso?.let { Text(it, style = tipos.labelSmall, color = cores.sobreErro) }
            }
            else -> {
                LinearProgressIndicator({ carga.progresso }, Modifier.fillMaxWidth())
                Text(
                    "Recebendo pela Rede Pessoal · ${(carga.progresso * 100).toInt()}%",
                    style = tipos.labelMedium,
                )
                FlowRow(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    TextButton(cancelar) { Text("Cancelar") }
                    TextButton(chat) { Text("Continuar no chat") }
                }
            }
        }
    }
}
