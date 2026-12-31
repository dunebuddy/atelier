package br.com.atelier.companion.ui.components

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.BuildConfig
import br.com.atelier.companion.Sessao
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FolhaConexao(
    sessao: Sessao,
    estado: EstadoConexao,
    aoVerTela: (parDeviceId: String?, parNome: String) -> Unit = { _, _ -> },
    fechar: () -> Unit,
) {
    val tema by sessao.repo.tema.collectAsState()
    val temaDesktop by sessao.repo.temaDesktop.collectAsState()
    val pc = estado.mandatario
    val alertas by sessao.alertasAtivos.collectAsState()
    var aviso by remember { mutableStateOf<String?>(null) }
    val modo by sessao.modo.collectAsState()
    val pares by sessao.repo.paresRede.collectAsState()
    val workspaces by sessao.repo.workspacesAutorizados.collectAsState()
    val detalhes by sessao.repo.escoposDetalhe.collectAsState()
    val workspaceAtivo by sessao.repo.workspaceAtivo.collectAsState()
    val somenteLeitura by sessao.repo.somenteLeitura.collectAsState()
    val aoVivo = modo == Sessao.Modo.REAL
    var confirmarDesparear by remember { mutableStateOf(false) }
    val fonteGrande = LocalDensity.current.fontScale >= 1.5f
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
    if (confirmarDesparear) {
        DialogoDesparear(
            { confirmarDesparear = false; fechar(); sessao.desparear() },
            { confirmarDesparear = false },
        )
    }
    ModalBottomSheet(
        onDismissRequest = fechar,
        containerColor = cores.surfaceRaised,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
    ) {
        Column(
            Modifier.testTag("folha_conexao")
                .verticalScroll(rememberScrollState())
                .padding(horizontal = margem)
                .padding(bottom = 28.dp)
        ) {
            Text("Conexão e preferências", style = tipos.headlineSmall)
            Secao(if (aoVivo) "Rede Pessoal" else "Rede Pessoal · prévia")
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
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                TextButton({ sessao.executar { reconectar() } }, enabled = !estado.reconectando) {
                    Text(if (estado.reconectando) "Reconectando…" else "Reconectar")
                }
                OutlinedButton(
                    onClick = {
                        fechar()
                        aoVerTela(pc.deviceId.takeIf { it.isNotBlank() }, pc.nome)
                    },
                    modifier = Modifier.testTag("btn_ver_tela_atual"),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                ) {
                    Icon(Icons.Outlined.DesktopWindows, null, Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("Ver tela")
                }
            }
            if (aoVivo) {
                TextButton(
                    { confirmarDesparear = true },
                    Modifier.testTag("btn_desparear"),
                ) {
                    Text("Desparear este celular", color = cores.sobreErro)
                }
            }
            HorizontalDivider()
            Secao("Computadores na rede", pares.size.takeIf { it > 0 })
            if (pares.isEmpty()) {
                Text(
                    "Este PC ainda não informou os outros computadores da sua rede.",
                    style = tipos.bodyMedium,
                    color = cores.textSecondary,
                    modifier = Modifier.testTag("sem_pares_rede"),
                )
            }
            pares.forEach { par ->
                Linha(
                    Icons.Outlined.Computer,
                    par.nome,
                    when {
                        par.atual -> "Conectado agora"
                        par.online -> "Online · toque para conectar"
                        else -> "Offline"
                    },
                    destaque = par.atual,
                    fim = {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            if (par.atual || par.online) {
                                TextButton(
                                    onClick = {
                                        fechar()
                                        aoVerTela(par.deviceId, par.nome)
                                    },
                                    contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                                    modifier = Modifier.testTag("btn_ver_tela_${par.deviceId}"),
                                ) {
                                    Icon(Icons.Outlined.DesktopWindows, null, Modifier.size(16.dp))
                                    Spacer(Modifier.width(4.dp))
                                    Text("Ver tela", style = tipos.labelMedium)
                                }
                            }
                            if (par.atual) {
                                Text(
                                    "Conectado",
                                    Modifier.testTag("selo_par_conectado"),
                                    style = tipos.labelMedium,
                                    color = cores.link,
                                )
                            } else {
                                Text(
                                    if (par.online) "online" else "offline",
                                    style = tipos.labelMedium,
                                    color = if (par.online) cores.link else cores.textSecondary,
                                )
                            }
                        }
                    },
                    modifier = Modifier.testTag("par_rede_${par.deviceId}"),
                ) {
                    if (!par.atual && par.online && !estado.reconectando) {
                        sessao.executar { conectarNoPc(par.deviceId) }
                    }
                }
            }
            HorizontalDivider()
            Secao("Workspaces autorizados", workspaces.size.takeIf { it > 0 })
            if (workspaces.isEmpty()) {
                Text(
                    "Nenhum liberado ainda. Libere um Workspace para este celular em qualquer PC da rede.",
                    style = tipos.bodyMedium,
                    color = cores.textSecondary,
                )
            }
            workspaces.forEach { id ->
                Linha(
                    if (id == workspaceAtivo) Icons.Outlined.RadioButtonChecked
                    else Icons.Outlined.FolderOpen,
                    rotuloWorkspace(id, workspaces, detalhes),
                    if (id == workspaceAtivo) "Em uso" else null,
                    destaque = id == workspaceAtivo,
                    modifier = Modifier.testTag("workspace_autorizado_$id"),
                ) {
                    if (id != workspaceAtivo) sessao.executar { selecionarWorkspace(id) }
                }
            }
            if (somenteLeitura) {
                Text(
                    "Este celular está em somente leitura: acompanha, mas não envia nem aprova.",
                    style = tipos.labelMedium,
                    color = cores.textSecondary,
                    modifier = Modifier.padding(top = 6.dp),
                )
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
                    Modifier.semantics { contentDescription = "Alertas em segundo plano" },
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
            SeletorTema(tema, temaDesktop, fonteGrande) { sessao.escolherTema(it) }
            Spacer(Modifier.height(22.dp))
            Text(
                "O PC executa as ações. Neste celular, você acompanha as conversas, responde aos agentes e abre arquivos sob demanda.",
                style = tipos.bodyMedium,
                color = cores.textSecondary,
            )
            Spacer(Modifier.height(12.dp))
            Text(
                "Companion ${BuildConfig.VERSION_NAME} · Rede ${BuildConfig.VERSAO_REDE}",
                style = tipos.labelMedium,
                color = cores.textSecondary,
                modifier = Modifier.testTag("versao_companion"),
            )
        }
    }
}

/** Confirmação antes de sair da Rede Pessoal: apaga identidade e chaves deste celular. */
@Composable
private fun DialogoDesparear(confirmar: () -> Unit, cancelar: () -> Unit) {
    AlertDialog(
        onDismissRequest = cancelar,
        containerColor = cores.surfaceRaised,
        title = { Text("Desparear este celular?", style = tipos.headlineSmall) },
        text = {
            Text(
                "O celular sai da Rede Pessoal e apaga a identidade e as chaves guardadas. " +
                    "Para voltar, será preciso ler um novo QR no PC. " +
                    "O aparelho continua listado na Rede Pessoal até você removê-lo no Atelier.",
                style = tipos.bodyMedium,
            )
        },
        confirmButton = {
            TextButton(confirmar, Modifier.testTag("btn_confirmar_desparear")) {
                Text("Desparear", color = cores.sobreErro)
            }
        },
        dismissButton = { TextButton(cancelar) { Text("Cancelar") } },
    )
}

/** Aparência: modos automáticos no topo e os 13 temas nativos em grade (1 coluna com fonte grande). */
@Composable
private fun SeletorTema(
    atual: Tema,
    temaDesktop: Tema?,
    fonteGrande: Boolean,
    escolher: (Tema) -> Unit,
) {
    val colunas = if (fonteGrande) 1 else 2
    Column(Modifier.testTag("seletor_tema"), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text("Automático", style = tipos.labelLarge, color = cores.textSecondary)
        GradeTemas(
            listOf(Tema.DESKTOP, Tema.SISTEMA),
            colunas,
            atual,
            temaDesktop,
            escolher,
        )
        Text(
            "Escuros (${Tema.escuros.size})",
            style = tipos.labelLarge,
            color = cores.textSecondary,
        )
        GradeTemas(Tema.escuros, colunas, atual, temaDesktop, escolher)
        Text(
            "Claros (${Tema.claros.size})",
            style = tipos.labelLarge,
            color = cores.textSecondary,
        )
        GradeTemas(Tema.claros, colunas, atual, temaDesktop, escolher)
    }
}

@Composable
private fun GradeTemas(
    temas: List<Tema>,
    colunas: Int,
    atual: Tema,
    temaDesktop: Tema?,
    escolher: (Tema) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        temas.chunked(colunas).forEach { linha ->
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                linha.forEach { opcao ->
                    CartaoTema(
                        opcao,
                        atual == opcao,
                        temaDesktop,
                        { escolher(opcao) },
                        Modifier.weight(1f),
                    )
                }
                repeat(colunas - linha.size) { Spacer(Modifier.weight(1f)) }
            }
        }
    }
}

@Composable
private fun CartaoTema(
    tema: Tema,
    ativo: Boolean,
    temaDesktop: Tema?,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    // Amostra: o próprio tema; nos automáticos, o que vale agora (PC) ou o do sistema.
    val amostra =
        when {
            tema.nativo -> tema
            tema == Tema.DESKTOP -> temaDesktop
            else -> if (isSystemInDarkTheme()) Tema.ESCURO else Tema.CLARO
        }
    val legenda =
        when (tema) {
            Tema.DESKTOP -> temaDesktop?.let { "Tema do PC: ${it.titulo}" } ?: "Aguardando a Rede Pessoal"
            Tema.SISTEMA -> "Claro ou escuro, como o celular"
            else -> null
        }
    val descricao = buildString {
        append("Tema ${tema.titulo}")
        legenda?.let { append(". $it") }
        if (ativo) append(". Selecionado")
    }
    val forma = formas.medium
    Row(
        modifier
            .heightIn(min = 52.dp)
            .clip(forma)
            .background(if (ativo) cores.surfaceInset else cores.surfaceRaised)
            .border(if (ativo) 2.dp else 1.dp, if (ativo) cores.primary else cores.outlineStrong, forma)
            .selectable(ativo, onClick = onClick, role = Role.RadioButton)
            .testTag("tema_${tema.name.lowercase()}")
            .semantics { contentDescription = descricao }
            .padding(horizontal = 10.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        AmostraCores(amostra)
        Column(Modifier.weight(1f)) {
            Text(
                tema.titulo,
                style = tipos.bodyMedium,
                color = cores.textPrimary,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            legenda?.let {
                Text(
                    it,
                    style = tipos.labelMedium,
                    color = cores.textSecondary,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
        if (ativo) {
            Icon(
                Icons.Outlined.Check,
                contentDescription = null,
                tint = cores.primary,
                modifier = Modifier.size(18.dp),
            )
        }
    }
}

/** Mini-amostra de 3 cores: fundo, cartão e acento. Vazia (tracejada) se o tema ainda é desconhecido. */
@Composable
private fun AmostraCores(tema: Tema?) {
    val forma = RoundedCornerShape(8.dp)
    Row(
        Modifier.size(width = 42.dp, height = 28.dp)
            .clip(forma)
            .border(1.dp, cores.outlineStrong, forma)
    ) {
        if (tema == null) {
            Box(Modifier.weight(1f).fillMaxHeight().background(cores.surfaceInset))
        } else {
            val p = PaletasAtelier.de(tema)
            listOf(p.surface, p.surfaceRaised, p.primary).forEach {
                Box(Modifier.weight(1f).fillMaxHeight().background(Color(it)))
            }
        }
    }
}
