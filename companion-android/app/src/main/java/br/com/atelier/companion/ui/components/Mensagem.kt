package br.com.atelier.companion.ui.components

import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material.icons.rounded.Stop
import androidx.compose.animation.core.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.ui.draw.alpha
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import br.com.atelier.companion.model.*
import br.com.atelier.companion.theme.*

/**
 * A mensagem do Paulo (balão à direita) ou UM turno inteiro do agente em um único card, igual ao
 * desktop: cabeçalho com o agente real, passos técnicos recolhíveis, corpo em Markdown e os
 * arquivos alterados no rodapé.
 */
@Composable
fun Mensagem(
    evento: EventoConversa,
    alterados: List<ArquivoAlterado>,
    abrir: (String) -> Unit,
    agenteDaConversa: String? = null,
) {
    if (evento.dePaulo) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            Text(
                evento.texto,
                Modifier.align(Alignment.CenterEnd)
                    .widthIn(max = maxWidth * 0.85f)
                    .background(cores.surfaceInset, formas.medium)
                    .border(1.dp, cores.primary.copy(alpha = 0.45f), formas.medium)
                    .padding(horizontal = 16.dp, vertical = 12.dp)
                    .testTag("balao_paulo"),
                style = tipos.bodyLarge,
            )
        }
        return
    }
    val agente = evento.agente ?: agenteDaConversa
    val barra = barraDoAgente(agente, cores.textSecondary)
    Column(
        Modifier.fillMaxWidth()
            .clip(formas.medium)
            .background(cores.surfaceRaised)
            .drawBehind {
                // barrinha lateral do agente (como no desktop), sem medir o conteúdo
                drawRect(brush = barra, size = Size(3.5.dp.toPx(), size.height))
            }
            .border(1.dp, cores.outline, formas.medium)
            .padding(start = 18.dp, top = 14.dp, end = 14.dp, bottom = 14.dp)
            .testTag("card_agente"),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            IconeAgente(agente, tamanho = 20.dp)
            Text(
                NomeAgente.formatar(agente),
                Modifier.padding(start = 8.dp).testTag("nome_agente"),
                style = tipos.titleMedium,
            )
        }
        if (evento.acoes.isNotEmpty()) {
            var aberto by rememberSaveable { mutableStateOf(false) }
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { aberto = !aberto },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    resumoDasAcoes(evento.acoes),
                    Modifier.weight(1f),
                    style = tipos.labelMedium,
                    color = cores.textSecondary,
                )
                Icon(
                    if (aberto) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                    "Ações técnicas",
                    tint = cores.textSecondary,
                )
            }
            if (aberto)
                Column(
                    Modifier.fillMaxWidth().background(cores.code, formas.small).padding(12.dp)
                ) {
                    evento.acoes.forEach { Text(it, style = tipos.bodySmall) }
                }
        }
        if (evento.texto.isNotBlank() || evento.acoes.isEmpty()) {
            Spacer(Modifier.height(8.dp))
            TextoMarkdown(evento.texto.ifBlank { "…" })
        }
        val arquivos = evento.arquivos.ifEmpty { listOfNotNull(evento.arquivo) }
        arquivos.mapNotNull { caminho -> alterados.find { it.caminho == caminho } }.forEach { arquivo ->
            Spacer(Modifier.height(10.dp))
            Linha(
                Icons.Outlined.Code,
                arquivo.caminho.substringAfterLast('/'),
                destaque = true,
                fim = { ContagemDiff(arquivo) },
            ) {
                abrir(arquivo.caminho)
            }
        }
    }
}

/** “Leu 3 arquivos · Executou 2 comandos”; sem leitura/comando, só a contagem de ações. */
internal fun resumoDasAcoes(acoes: List<String>): String {
    val leituras = acoes.count { it.startsWith("Leu ") }
    val comandos = acoes.count { it.startsWith("Executou ") }
    val edicoes = acoes.count { it.startsWith("Editou ") }
    return buildList {
            if (leituras > 0) add("Leu $leituras ${if (leituras == 1) "arquivo" else "arquivos"}")
            if (comandos > 0) add("Executou $comandos ${if (comandos == 1) "comando" else "comandos"}")
            if (edicoes > 0) add("Editou $edicoes ${if (edicoes == 1) "arquivo" else "arquivos"}")
        }
        .joinToString(" · ")
        .ifEmpty { "${acoes.size} ações" }
}

/** Card vivo no fim do fio: "<Agente> pensando…" (ou a tarefa do plano) + Parar, como no desktop. */
@Composable
fun AgentePensando(
    agente: String?,
    tarefa: String?,
    podeParar: Boolean,
    parar: () -> Unit,
) {
    val barra = barraDoAgente(agente, cores.textSecondary)
    val nome = NomeAgente.formatar(agente)
    val texto = if (tarefa != null) "$nome · $tarefa…" else "$nome pensando…"
    Row(
        Modifier.fillMaxWidth()
            .clip(formas.medium)
            .background(cores.surfaceRaised)
            .drawBehind { drawRect(brush = barra, size = Size(3.5.dp.toPx(), size.height)) }
            .border(1.dp, cores.outline, formas.medium)
            .padding(start = 18.dp, top = 8.dp, end = 8.dp, bottom = 8.dp)
            .testTag("card_pensando"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        IconeAgente(agente, tamanho = 20.dp)
        PontinhosPulsando(Modifier.padding(start = 10.dp))
        Text(
            texto,
            Modifier.weight(1f).padding(start = 8.dp).testTag("texto_pensando"),
            style = tipos.bodyMedium,
            color = cores.textSecondary,
            maxLines = 2,
        )
        TextButton(parar, Modifier.testTag("btn_parar"), enabled = podeParar) {
            Icon(Icons.Rounded.Stop, null, Modifier.size(14.dp))
            Text("Parar", Modifier.padding(start = 4.dp), style = tipos.labelMedium)
        }
    }
}

@Composable
private fun PontinhosPulsando(modifier: Modifier = Modifier) {
    val t = rememberInfiniteTransition(label = "pontinhos")
    Row(modifier, horizontalArrangement = Arrangement.spacedBy(3.dp), verticalAlignment = Alignment.CenterVertically) {
        for (i in 0 until 3) {
            val a by t.animateFloat(
                0.25f, 1f,
                infiniteRepeatable(tween(600, delayMillis = i * 150), RepeatMode.Reverse),
                label = "p$i",
            )
            Box(Modifier.size(5.dp).alpha(a).background(cores.textSecondary, CircleShape))
        }
    }
}
