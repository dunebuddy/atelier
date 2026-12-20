package br.com.atelier.companion.ui.components

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FolhaConexao(sessao: Sessao, estado: EstadoConexao, fechar: () -> Unit) {
    val tema by sessao.repo.tema.collectAsState()
    val pc = estado.mandatario
    val alertas by sessao.alertasAtivos.collectAsState()
    var aviso by remember { mutableStateOf<String?>(null) }
    // Android 13+: a permissão só é pedida quando o usuário liga os alertas ou testa.
    var depoisDaPermissao by remember { mutableStateOf<(() -> Unit)?>(null) }
    val pedirNotificacoes =
        rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
            if (ok) depoisDaPermissao?.invoke()
            else aviso = "Sem permissão de notificações, o Android não mostra os alertas."
            depoisDaPermissao = null
        }

    fun comPermissao(acao: () -> Unit) {
        aviso = null
        if (sessao.temPermissaoNotificacao()) acao()
        else {
            depoisDaPermissao = acao
            pedirNotificacoes.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    fun data(unix: Long, formato: String) =
        Instant.ofEpochSecond(unix)
            .atZone(ZoneId.systemDefault())
            .format(DateTimeFormatter.ofPattern(formato))
    ModalBottomSheet(
        onDismissRequest = fechar,
        containerColor = cores.surfaceRaised,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        Column(
            Modifier.verticalScroll(rememberScrollState())
                .padding(horizontal = margem)
                .padding(bottom = 28.dp)
        ) {
            Text("Conexão e preferências", style = tipos.headlineSmall)
            Secao("PC mandatário · prévia")
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Icon(Icons.Outlined.Computer, null, tint = cores.link)
                Text("${pc.nome}  ·  ${pc.rota}", style = tipos.titleMedium)
            }
            Spacer(Modifier.height(12.dp))
            Text(
                "Último contato às ${data(pc.ultimoContato, "HH:mm:ss")}",
                style = tipos.bodyMedium,
            )
            Text(
                "Vigência de 90 dias · até ${data(pc.vigenciaAte, "dd/MM/yyyy")}",
                style = tipos.bodyMedium,
            )
            TextButton({ sessao.executar { reconectar() } }, enabled = !estado.reconectando) {
                Text(if (estado.reconectando) "Reconectando…" else "Reconectar")
            }
            HorizontalDivider()
            Secao("Alertas")
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Alertas em segundo plano", style = tipos.titleMedium)
                    Text(
                        "Mantém um aviso discreto de conexão. Com a tela bloqueada, as notificações não mostram conteúdo.",
                        style = tipos.bodyMedium,
                        color = cores.textSecondary,
                    )
                }
                Switch(
                    alertas,
                    { ligar ->
                        if (ligar) comPermissao { sessao.ativarAlertas() }
                        else sessao.desativarAlertas()
                    },
                    colors =
                        SwitchDefaults.colors(
                            checkedTrackColor = cores.primary,
                            checkedThumbColor = cores.onPrimary,
                        ),
                )
            }
            TextButton({
                comPermissao {
                    if (!sessao.testarNotificacao()) aviso = "O Android bloqueou a notificação."
                }
            }) {
                Text("Testar notificação")
            }
            aviso?.let { Text(it, style = tipos.labelMedium, color = cores.sobreErro) }
            HorizontalDivider()
            Secao("Aparência")
            SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                Tema.entries.forEachIndexed { i, opcao ->
                    SegmentedButton(
                        tema == opcao,
                        { sessao.escolherTema(opcao) },
                        shape = SegmentedButtonDefaults.itemShape(i, 3),
                        colors =
                            SegmentedButtonDefaults.colors(
                                activeContainerColor = cores.primary,
                                activeContentColor = cores.onPrimary,
                            ),
                        icon = {},
                    ) {
                        Text(opcao.titulo)
                    }
                }
            }
            Spacer(Modifier.height(22.dp))
            Text(
                "O PC executa as ações. Neste celular, você acompanha as conversas, responde aos agentes e abre arquivos sob demanda.",
                style = tipos.bodyMedium,
                color = cores.textSecondary,
            )
        }
    }
}
